use super::*;
use crate::{request_context::get_engine_protocol, schema::*};
use bigdecimal::{BigDecimal, ToPrimitive};
use chrono::prelude::*;
use core::fmt;
use indexmap::{IndexMap, IndexSet};
use query_structure::{DefaultKind, Placeholder, PrismaValue, PrismaValueType};
use std::{borrow::Cow, convert::TryFrom, rc::Rc, str::FromStr};
use user_facing_errors::query_engine::validation::ValidationError;
use uuid::Uuid;

pub(crate) struct QueryDocumentParser;

type ResolveField<'a, 'b> = &'b dyn Fn(&str) -> Option<OutputField<'a>>;

impl QueryDocumentParser {
    pub(crate) fn new() -> Self {
        Self
    }

    // Public entry point to parsing the query document (as denoted by `selections`) against the `schema_object`.
    pub fn parse<'a>(
        &self,
        selections: &[Selection],
        exclusions: Option<&[Exclusion]>,
        schema_object: &ObjectType<'a>,
        fields: ResolveField<'a, '_>,
        query_schema: &'a QuerySchema,
    ) -> QueryParserResult<ParsedObject<'a>> {
        self.parse_object(
            Path::default(),
            Path::default(),
            selections,
            exclusions,
            schema_object,
            Some(fields),
            query_schema,
        )
    }

    /// Parses and validates a set of selections against a schema (output) object.
    /// On an output object, optional types designate whether or not an output field can be nulled.
    /// In contrast, nullable and optional types on an input object are separate concepts.
    /// The above is the reason we don't need to check nullability here, as it is done by the output
    /// validation in the serialization step.
    #[allow(clippy::too_many_arguments)]
    fn parse_object<'a>(
        &self,
        selection_path: Path,
        argument_path: Path,
        selections: &[Selection],
        exclusions: Option<&[Exclusion]>,
        schema_object: &ObjectType<'a>,
        resolve_field: Option<ResolveField<'a, '_>>,
        query_schema: &'a QuerySchema,
    ) -> QueryParserResult<ParsedObject<'a>> {
        if selections.is_empty() {
            return Err(ValidationError::empty_selection(
                selection_path.segments(),
                conversions::schema_object_to_output_type_description(schema_object),
            ));
        }

        let resolve_adhoc = move |name: &str| schema_object.find_field(name).cloned();
        let resolve_field = resolve_field.unwrap_or(&resolve_adhoc);

        if let Some(exclusions) = exclusions {
            for exclusion in exclusions {
                if resolve_field(&exclusion.name).is_none() {
                    return Err(ValidationError::unknown_selection_field(
                        selection_path.add(exclusion.name.to_owned()).segments(),
                        conversions::schema_object_to_output_type_description(schema_object),
                    ));
                }
            }
        }

        selections
            .iter()
            .map(|selection| {
                let field_name = selection.name();
                match resolve_field(field_name) {
                    Some(field) => self.parse_field(
                        selection_path.clone(),
                        argument_path.clone(),
                        selection,
                        field,
                        query_schema,
                    ),
                    None => Err(ValidationError::unknown_selection_field(
                        selection_path.add(field_name.to_owned()).segments(),
                        conversions::schema_object_to_output_type_description(schema_object),
                    )),
                }
            })
            .collect::<QueryParserResult<Vec<_>>>()
            .map(|fields| ParsedObject { fields })
    }

    /// Parses and validates a selection against a schema (output) field.
    fn parse_field<'a>(
        &self,
        selection_path: Path,
        argument_path: Path,
        selection: &Selection,
        schema_field: OutputField<'a>,
        query_schema: &'a QuerySchema,
    ) -> QueryParserResult<FieldPair<'a>> {
        let selection_path = selection_path.add(schema_field.name().clone().into_owned());

        // Parse and validate all provided arguments for the field
        self.parse_arguments(
            selection_path.clone(),
            argument_path.clone(),
            &schema_field,
            selection.arguments(),
            query_schema,
        )
        .and_then(move |arguments| {
            if !selection.nested_selections().is_empty() && schema_field.field_type().is_scalar() {
                Err(ValidationError::selection_set_on_scalar(
                    selection.name().to_string(),
                    selection_path.segments(),
                ))
            } else {
                // If the output type of the field is an object type of any form, validate the sub selection as well.
                let nested_fields = schema_field.field_type().as_object_type().map(|obj| {
                    self.parse_object(
                        selection_path.clone(),
                        argument_path.clone(),
                        selection.nested_selections(),
                        selection.nested_exclusions(),
                        obj,
                        None,
                        query_schema,
                    )
                });

                let nested_fields = match nested_fields {
                    Some(sub) => Some(sub?),
                    None => None,
                };

                let parsed_field = ParsedField {
                    name: selection.name().to_string(),
                    alias: selection.alias().clone(),
                    arguments,
                    nested_fields,
                };

                Ok(FieldPair {
                    parsed_field,
                    schema_field,
                })
            }
        })
    }

    /// Parses and validates selection arguments against a schema defined field.
    fn parse_arguments<'a>(
        &self,
        selection_path: Path,
        argument_path: Path,
        schema_field: &OutputField<'a>,
        given_arguments: &[(String, ArgumentValue)],
        query_schema: &'a QuerySchema,
    ) -> QueryParserResult<Vec<ParsedArgument<'a>>> {
        for (name, _) in given_arguments {
            if !schema_field.arguments().iter().any(|arg| arg.name == name.as_str()) {
                let argument_path = argument_path.add(name.clone());
                return Err(ValidationError::unknown_argument(
                    selection_path.segments(),
                    argument_path.segments(),
                    conversions::schema_arguments_to_argument_description_vec(schema_field.arguments().iter().cloned()),
                ));
            }
        }

        // Check remaining arguments
        schema_field
            .arguments()
            .iter()
            .filter_map(|input_field| {
                // Match schema argument field to an argument field in the incoming document.
                let selection_arg = given_arguments
                    .iter()
                    .find(|given_argument| given_argument.0 == input_field.name)
                    .map(|(_, value)| value)
                    .cloned();

                let argument_path = argument_path.add(input_field.name.clone().into_owned());

                let validate_other_required_args = || {
                    for req_name in input_field.requires_other_fields() {
                        if !given_arguments.iter().any(|(name, _)| name == req_name) {
                            let Some(req_field) = schema_field.arguments().iter().find(|f| f.name == *req_name) else {
                                panic!("argument {} requires unknown argument {req_name}", input_field.name)
                            };
                            return Err(ValidationError::conditionally_required_argument_missing(
                                &selection_path.segments(),
                                &argument_path.parent().add(req_name.to_string()).segments(),
                                &argument_path.segments(),
                                &conversions::input_types_to_input_type_descriptions(req_field.field_types()),
                            ));
                        }
                    }
                    Ok(())
                };

                // If optional and not present ignore the field.
                // If present or has a default, process the value.
                // If not present but required, throw a validation error.
                match selection_arg.or_else(|| {
                    input_field
                        .default_value
                        .as_ref()
                        .and_then(DefaultKind::get)
                        .map(ArgumentValue::from)
                }) {
                    Some(value) => Some(validate_other_required_args().and_then(|_| {
                        self.parse_input_value(
                            selection_path.clone(),
                            argument_path,
                            value,
                            input_field.field_types(),
                            query_schema,
                            input_field.is_parameterizable(),
                        )
                        .map(|value| ParsedArgument {
                            name: input_field.name.clone().into_owned(),
                            value,
                        })
                    })),
                    None if !input_field.is_required() => None,
                    _ => Some(Err(ValidationError::required_argument_missing(
                        selection_path.segments(),
                        argument_path.segments(),
                        &conversions::input_types_to_input_type_descriptions(input_field.field_types()),
                    ))),
                }
            })
            .collect()
    }

    /// Parses and validates an ArgumentValue against possible input types.
    /// Matching is done in order of definition on the input type. First matching type wins.
    fn parse_input_value<'a>(
        &self,
        selection_path: Path,
        argument_path: Path,
        value: ArgumentValue,
        possible_input_types: &[InputType<'a>],
        query_schema: &'a QuerySchema,
        is_parameterizable: bool,
    ) -> QueryParserResult<ParsedInputValue<'a>> {
        let mut failures = Vec::new();

        macro_rules! try_this {
            ($e:expr) => {
                match $e {
                    success @ Ok(_) => return success,
                    Err(failure) => {
                        failures.push(failure);
                    }
                }
            };
        }

        for input_type in possible_input_types {
            match (value.clone(), input_type) {
                // With the JSON protocol, JSON values are sent as deserialized values.
                // This means JSON can match with pretty much anything. A string, an int, an object, an array.
                // This is an early catch-all.
                // We do not get into this catch-all if the value is already Json, or if it's a FieldRef,
                // Enum or Placeholder, because they've already been disambiguated at the procotol level.
                (value, InputType::<'a>::Scalar(ScalarType::Json))
                    if value.should_be_parsed_as_json() && get_engine_protocol().is_json() =>
                {
                    return Ok(ParsedInputValue::Single(self.to_json(
                        &selection_path,
                        &argument_path,
                        &value,
                    )?));
                }
                // With the JSON protocol, JSON values are sent as deserialized values.
                // This means that a JsonList([1, 2]) will be coerced as an `ArgumentValue::List([1, 2])`.
                // We need this early matcher to make sure we coerce this array back to JSON.
                (list @ ArgumentValue::List(_), InputType::Scalar(ScalarType::JsonList))
                    if get_engine_protocol().is_json() =>
                {
                    let json_val = serde_json::to_value(list.clone()).map_err(|err| {
                        ValidationError::invalid_argument_value(
                            selection_path.segments(),
                            argument_path.segments(),
                            format!("{list:?}"),
                            "JSON array",
                            Some(Box::new(err)),
                        )
                    })?;
                    let json_list = self.parse_json_list_from_value(&selection_path, &argument_path, json_val)?;

                    return Ok(ParsedInputValue::Single(json_list));
                }
                (ArgumentValue::Scalar(pv), input_type) => match (pv, input_type) {
                    // Null handling
                    (PrismaValue::Null, InputType::Scalar(ScalarType::Null)) => {
                        return Ok(ParsedInputValue::Single(PrismaValue::Null));
                    }
                    (PrismaValue::Null, input_type) => try_this!(Err(ValidationError::required_argument_missing(
                        selection_path.segments(),
                        argument_path.segments(),
                        &conversions::input_types_to_input_type_descriptions(std::slice::from_ref(input_type)),
                    ))),
                    // Scalar handling
                    (pv, InputType::Scalar(st)) => try_this!(
                        self.parse_scalar(&selection_path, &argument_path, pv, *st, &value, is_parameterizable)
                            .map(ParsedInputValue::Single)
                    ),

                    // Enum handling
                    (pv @ PrismaValue::Enum(_), InputType::Enum(et)) => {
                        try_this!(self.parse_enum(&selection_path, &argument_path, pv, et))
                    }
                    (pv @ PrismaValue::String(_), InputType::Enum(et)) => {
                        try_this!(self.parse_enum(&selection_path, &argument_path, pv, et))
                    }
                    (pv @ PrismaValue::Boolean(_), InputType::Enum(et)) => {
                        try_this!(self.parse_enum(&selection_path, &argument_path, pv, et))
                    }
                    (PrismaValue::Placeholder(placeholder), InputType::Enum(et)) => {
                        try_this!(self.parse_parameterized_enum(
                            &selection_path,
                            &argument_path,
                            &value,
                            placeholder,
                            et,
                            is_parameterizable
                        ))
                    }

                    // Parameterized list handling
                    (PrismaValue::Placeholder(placeholder), InputType::List(elem_type)) => {
                        try_this!(self.parse_parameterized_list(
                            &selection_path,
                            &argument_path,
                            &value,
                            placeholder,
                            elem_type,
                            is_parameterizable
                        ))
                    }

                    // Invalid combinations
                    (_, input_type) => try_this!(Err(invalid_argument_type_error(
                        &selection_path,
                        &argument_path,
                        input_type,
                        &value,
                    ))),
                },

                // Non-parameterized list handling
                (ArgumentValue::List(values), InputType::List(l)) => try_this!(
                    self.parse_list(
                        &selection_path,
                        &argument_path,
                        values.clone(),
                        l,
                        query_schema,
                        is_parameterizable
                    )
                    .map(ParsedInputValue::List)
                ),

                // Object handling
                (ArgumentValue::Object(o) | ArgumentValue::FieldRef(o), InputType::Object(obj)) => try_this!(
                    self.parse_input_object(
                        selection_path.clone(),
                        argument_path.clone(),
                        o.clone(),
                        obj,
                        query_schema,
                    )
                    .map(ParsedInputValue::Map)
                ),

                // Invalid combinations
                (_, input_type) => try_this!(Err(invalid_argument_type_error(
                    &selection_path,
                    &argument_path,
                    input_type,
                    &value,
                ))),
            };
        }

        match failures.len() {
            0 => unreachable!("No success and no failure in query document parser."),
            1 => Err(failures.into_iter().next().unwrap()),
            _ => Err(ValidationError::union(failures.into_iter().collect())),
        }
    }

    /// Attempts to parse given query value into a concrete PrismaValue based on given scalar type.
    fn parse_scalar(
        &self,
        selection_path: &Path,
        argument_path: &Path,
        value: PrismaValue,
        scalar_type: ScalarType,
        argument_value: &ArgumentValue,
        is_parameterizable: bool,
    ) -> QueryParserResult<PrismaValue> {
        match (value, scalar_type) {
            // Identity matchers
            (PrismaValue::String(s), ScalarType::String) => Ok(PrismaValue::String(s)),
            (PrismaValue::Boolean(b), ScalarType::Boolean) => Ok(PrismaValue::Boolean(b)),
            (PrismaValue::Json(json), ScalarType::Json) => Ok(PrismaValue::Json(json)),
            (PrismaValue::Uuid(uuid), ScalarType::UUID) => Ok(PrismaValue::Uuid(uuid)),
            (PrismaValue::Bytes(bytes), ScalarType::Bytes) => Ok(PrismaValue::Bytes(bytes)),
            (PrismaValue::BigInt(b_int), ScalarType::BigInt) => Ok(PrismaValue::BigInt(b_int)),
            (PrismaValue::DateTime(s), ScalarType::DateTime) => Ok(PrismaValue::DateTime(s)),
            (PrismaValue::Null, ScalarType::Null) => Ok(PrismaValue::Null),

            // String coercion matchers
            (PrismaValue::String(s), ScalarType::JsonList) => {
                self.parse_json_list_from_str(selection_path, argument_path, &s)
            }
            (PrismaValue::String(s), ScalarType::Bytes) => self.parse_bytes(selection_path, argument_path, s),
            (PrismaValue::String(s), ScalarType::Decimal) => self.parse_decimal(selection_path, argument_path, s),
            (PrismaValue::String(s), ScalarType::BigInt) => self.parse_bigint(selection_path, argument_path, s),
            (PrismaValue::String(s), ScalarType::UUID) => self
                .parse_uuid(selection_path, argument_path, s.as_str())
                .map(PrismaValue::Uuid),
            (PrismaValue::String(s), ScalarType::Json) => Ok(PrismaValue::Json(
                self.parse_json(selection_path, argument_path, &s).map(|_| s)?,
            )),
            (PrismaValue::String(s), ScalarType::DateTime) => self
                .parse_datetime(selection_path, argument_path, s.as_str())
                .map(PrismaValue::DateTime),

            // Int coercion matchers
            (PrismaValue::Int(i), ScalarType::Int) => Ok(PrismaValue::Int(i)),
            (PrismaValue::Int(i), ScalarType::Float) => Ok(PrismaValue::Float(BigDecimal::from(i))),
            (PrismaValue::Int(i), ScalarType::Decimal) => Ok(PrismaValue::Float(BigDecimal::from(i))),
            (PrismaValue::Int(i), ScalarType::BigInt) => Ok(PrismaValue::BigInt(i)),

            // Float coercion matchers
            (PrismaValue::Float(f), ScalarType::Float) => Ok(PrismaValue::Float(f)),
            (PrismaValue::Float(f), ScalarType::Decimal) => Ok(PrismaValue::Float(f)),
            // Integral floats (e.g. `10.0` coming from JSON) are accepted as `Int`,
            // but a fractional value must not be silently truncated to an integer.
            (PrismaValue::Float(f), ScalarType::Int) => {
                if !f.is_integer() {
                    Err(ValidationError::invalid_argument_value(
                        selection_path.segments(),
                        argument_path.segments(),
                        f.to_string(),
                        "Int",
                        None,
                    ))
                } else {
                    match f.to_i64() {
                        Some(converted) => Ok(PrismaValue::Int(converted)),
                        None => Err(ValidationError::value_too_large(
                            selection_path.segments(),
                            argument_path.segments(),
                            f.to_string(),
                        )),
                    }
                }
            }

            // UUID coercion matchers
            (PrismaValue::Uuid(uuid), ScalarType::String) => Ok(PrismaValue::String(uuid.to_string())),

            // Generator calls cannot be encoded in the JSON protocol and can
            // only be injected by the query parser when evaluating the default
            // values of optional fields, so it should not be possible for them
            // to be used in unexpected places or with wrong types. Therefore
            // we only verify the return type in debug builds and in tests but
            // not in release builds.
            #[cfg(debug_assertions)]
            (
                PrismaValue::GeneratorCall {
                    name,
                    args,
                    return_type,
                },
                scalar_type,
            ) if prisma_value_type_matches_scalar_type(&return_type, scalar_type) => Ok(PrismaValue::GeneratorCall {
                name,
                args,
                return_type,
            }),
            #[cfg(not(debug_assertions))]
            (pv @ PrismaValue::GeneratorCall { .. }, _) => Ok(pv),

            // Placeholders are allowed if the current location is parameterizable
            // and the provided placeholder has a compatible type. We check the
            // type compatibility as part of the pattern and not in the `if` statement
            // within the match arm because we want to fall back to the final match
            // arm on type mismatch and get a generic "invalid argument type error"
            // that doesn't mention placeholders.
            (PrismaValue::Placeholder(placeholder), scalar_type)
                if prisma_value_type_matches_scalar_type(&placeholder.r#type, scalar_type) =>
            {
                if is_parameterizable {
                    Ok(placeholder.into())
                } else {
                    Err(unexpected_placeholder_error(
                        selection_path,
                        argument_path,
                        &placeholder,
                        &scalar_type.to_string(),
                    ))
                }
            }

            // All other combinations are value type mismatches.
            (_, _) => Err(invalid_argument_type_error(
                selection_path,
                argument_path,
                &InputType::Scalar(scalar_type),
                argument_value,
            )),
        }
    }

    fn parse_datetime(
        &self,
        selection_path: &Path,
        argument_path: &Path,
        s: &str,
    ) -> QueryParserResult<DateTime<FixedOffset>> {
        query_structure::parse_datetime(s).map_err(|err| {
            ValidationError::invalid_argument_value(
                selection_path.segments(),
                argument_path.segments(),
                s.to_string(),
                "ISO-8601 DateTime",
                Some(Box::new(err)),
            )
        })
    }

    fn parse_bytes(&self, selection_path: &Path, argument_path: &Path, s: String) -> QueryParserResult<PrismaValue> {
        query_structure::decode_bytes(&s)
            .map(PrismaValue::Bytes)
            .map_err(|err| {
                ValidationError::invalid_argument_value(
                    selection_path.segments(),
                    argument_path.segments(),
                    s.to_string(),
                    "base64 String",
                    Some(Box::new(err)),
                )
            })
    }

    fn parse_decimal(
        &self,
        selection_path: &Path,
        argument_path: &Path,
        value: String,
    ) -> QueryParserResult<PrismaValue> {
        BigDecimal::from_str(&value).map(PrismaValue::Float).map_err(|err| {
            ValidationError::invalid_argument_value(
                selection_path.segments(),
                argument_path.segments(),
                value,
                "decimal String",
                Some(Box::new(err)),
            )
        })
    }

    fn parse_bigint(
        &self,
        selection_path: &Path,
        argument_path: &Path,
        value: String,
    ) -> QueryParserResult<PrismaValue> {
        value.parse::<i64>().map(PrismaValue::BigInt).map_err(|err| {
            ValidationError::invalid_argument_value(
                selection_path.segments(),
                argument_path.segments(),
                value,
                "big integer String",
                Some(Box::new(err)),
            )
        })
    }

    fn parse_json_list_from_str(
        &self,
        selection_path: &Path,
        argument_path: &Path,
        value: &str,
    ) -> QueryParserResult<PrismaValue> {
        let json = self.parse_json(selection_path, argument_path, value)?;
        self.parse_json_list_from_value(selection_path, argument_path, json)
    }

    fn parse_json_list_from_value(
        &self,
        selection_path: &Path,
        argument_path: &Path,
        json: serde_json::Value,
    ) -> QueryParserResult<PrismaValue> {
        let values = json.as_array().ok_or_else(|| {
            ValidationError::invalid_argument_value(
                selection_path.segments(),
                argument_path.segments(),
                json.to_string(),
                "JSON array",
                None,
            )
        })?;

        let mut prisma_values = Vec::with_capacity(values.len());

        for v in values.iter() {
            let pv = PrismaValue::try_from(v.clone()).map_err(|err| {
                ValidationError::invalid_argument_value(
                    selection_path.segments(),
                    argument_path.segments(),
                    json.to_string(),
                    "Flat JSON array (no nesting)",
                    Some(Box::new(err)),
                )
            })?;

            prisma_values.push(pv);
        }

        Ok(PrismaValue::List(prisma_values))
    }

    fn parse_json(&self, selection_path: &Path, argument_path: &Path, s: &str) -> QueryParserResult<serde_json::Value> {
        serde_json::from_str(s).map_err(|err| {
            ValidationError::invalid_argument_value(
                selection_path.segments(),
                argument_path.segments(),
                s.to_string(),
                "JSON String",
                Some(Box::new(err)),
            )
        })
    }

    fn to_json(
        &self,
        selection_path: &Path,
        argument_path: &Path,
        value: &ArgumentValue,
    ) -> QueryParserResult<PrismaValue> {
        serde_json::to_string(&value)
            .map_err(|err| {
                ValidationError::invalid_argument_value(
                    selection_path.segments(),
                    argument_path.segments(),
                    format!("{value:?}"),
                    "JSON String",
                    Some(Box::new(err)),
                )
            })
            .map(PrismaValue::Json)
    }

    fn parse_uuid(&self, selection_path: &Path, argument_path: &Path, s: &str) -> QueryParserResult<Uuid> {
        Uuid::parse_str(s).map_err(|err| {
            ValidationError::invalid_argument_value(
                selection_path.segments(),
                argument_path.segments(),
                s.to_string(),
                "UUID String",
                Some(Box::new(err)),
            )
        })
    }

    fn parse_list<'a>(
        &self,
        selection_path: &Path,
        argument_path: &Path,
        values: Vec<ArgumentValue>,
        value_type: &InputType<'a>,
        query_schema: &'a QuerySchema,
        is_parameterizable: bool,
    ) -> QueryParserResult<Vec<ParsedInputValue<'a>>> {
        values
            .into_iter()
            .map(|val| {
                self.parse_input_value(
                    selection_path.clone(),
                    argument_path.clone(),
                    val,
                    std::slice::from_ref(value_type),
                    query_schema,
                    is_parameterizable,
                )
            })
            .collect::<QueryParserResult<Vec<ParsedInputValue<'a>>>>()
    }

    fn parse_parameterized_list<'a>(
        &self,
        selection_path: &Path,
        argument_path: &Path,
        argument_value: &ArgumentValue,
        placeholder: Placeholder,
        element_input_type: &InputType<'a>,
        is_parameterizable: bool,
    ) -> QueryParserResult<ParsedInputValue<'a>> {
        if !is_parameterizable {
            return Err(unexpected_placeholder_error(
                selection_path,
                argument_path,
                &placeholder,
                "List",
            ));
        }

        let error = || {
            invalid_argument_type_error(
                selection_path,
                argument_path,
                &InputType::List(element_input_type.to_owned().into()),
                argument_value,
            )
        };

        if placeholder.r#type == PrismaValueType::Json
            && matches!(element_input_type, InputType::Scalar(ScalarType::Json))
        {
            // Allow handling a JSON placeholder as a list. This is needed to support the equality
            // operator for JSON arrays.
            // JSON array arguments are treated as scalars rather than arrays by default, since the
            // code that infers their type cannot differentiate between a value that's meant to be
            // a database-level array versus a JSON-level array. This would normally lead to a type
            // mismatch, hence this workaround is needed.
            return Ok(ParsedInputValue::Single(
                placeholder
                    .with_type(PrismaValueType::List(PrismaValueType::Json.into()))
                    .into(),
            ));
        }

        let PrismaValueType::List(inner_type) = &placeholder.r#type else {
            return Err(error());
        };

        let element_type_matches = match element_input_type {
            InputType::Scalar(scalar_type) => prisma_value_type_matches_scalar_type(inner_type, *scalar_type),
            InputType::Enum(_) => matches!(**inner_type, PrismaValueType::Enum),
            InputType::List(_) | InputType::Object(_) => {
                return Err(ValidationError::unexpected_runtime_error(
                    "Lists of lists or objects must not be parameterizable, this is a bug".into(),
                ));
            }
        };

        if element_type_matches {
            Ok(ParsedInputValue::Single(placeholder.into()))
        } else {
            Err(error())
        }
    }

    fn parse_enum<'a>(
        &self,
        selection_path: &Path,
        argument_path: &Path,
        val: PrismaValue,
        typ: &EnumType,
    ) -> QueryParserResult<ParsedInputValue<'a>> {
        let raw = match val {
            PrismaValue::Enum(s) => s,
            PrismaValue::String(s) => s,
            PrismaValue::Boolean(b) => if b { "true" } else { "false" }.to_owned(), // Case where a bool was misinterpreted as constant literal
            _ => {
                return Err(ValidationError::invalid_argument_value(
                    selection_path.segments(),
                    argument_path.segments(),
                    format!("{val:?}"),
                    &typ.name(),
                    None,
                ));
            }
        };

        let err = |name: &str| {
            Err(ValidationError::invalid_argument_value(
                selection_path.segments(),
                argument_path.segments(),
                raw.clone(),
                name,
                None,
            ))
        };

        match typ {
            EnumType::Database(db) => match db.map_input_value(&raw) {
                Some(value) => Ok(ParsedInputValue::Single(value)),
                None => err(&db.identifier().name()),
            },
            EnumType::String(s) => match s.value_for(raw.as_str()) {
                Some(val) => Ok(ParsedInputValue::Single(PrismaValue::Enum(val.to_owned()))),
                None => err(&s.identifier().name()),
            },
            EnumType::FieldRef(f) => match f.value_for(raw.as_str()) {
                Some(value) => Ok(ParsedInputValue::ScalarField(value.clone())),
                None => err(&f.identifier().name()),
            },
        }
    }

    fn parse_parameterized_enum<'a>(
        &self,
        selection_path: &Path,
        argument_path: &Path,
        argument_value: &ArgumentValue,
        placeholder: Placeholder,
        enum_type: &EnumType,
        is_parameterizable: bool,
    ) -> QueryParserResult<ParsedInputValue<'a>> {
        if !is_parameterizable {
            return Err(unexpected_placeholder_error(
                selection_path,
                argument_path,
                &placeholder,
                &enum_type.name(),
            ));
        }

        if matches!(placeholder.r#type, PrismaValueType::Enum) {
            Ok(ParsedInputValue::Single(placeholder.into()))
        } else {
            Err(invalid_argument_type_error(
                selection_path,
                argument_path,
                &InputType::Enum(enum_type.to_owned()),
                argument_value,
            ))
        }
    }

    /// Parses and validates an input object recursively.
    fn parse_input_object<'a>(
        &self,
        selection_path: Path,
        argument_path: Path,
        object: ArgumentValueObject,
        schema_object: &InputObjectType<'a>,
        query_schema: &'a QuerySchema,
    ) -> QueryParserResult<ParsedInputMap<'a>> {
        let fields = schema_object.get_fields().iter();
        let valid_field_names: IndexSet<Cow<'_, str>> = fields.clone().map(|field| field.name.clone()).collect();
        let given_field_names: IndexSet<Cow<'_, str>> = object.iter().map(|(k, _)| Cow::Borrowed(k.as_str())).collect();
        let missing_field_names = valid_field_names.difference(&given_field_names);
        let schema_fields: IndexMap<Cow<'_, str>, InputField<'_>> =
            fields.map(|f| (f.name.clone(), f.clone())).collect();

        // First, filter-in those fields that are not given but have a default value in the schema.
        // As in practise, it is like if they were given with said default value.
        let defaults = missing_field_names
            .filter_map(|unset_field_name| {
                let field = schema_fields.get(unset_field_name.as_ref()).unwrap();
                let argument_path = argument_path.add(field.name.clone().into_owned());

                // If the input field has a default, add the default to the result.
                // If it's not optional and has no default, a required field has not been provided.
                match &field.default_value {
                    Some(default_value) => {
                        match self.parse_input_value(
                            selection_path.clone(),
                            argument_path,
                            default_value.get()?.into(),
                            field.field_types(),
                            query_schema,
                            field.is_parameterizable(),
                        ) {
                            Ok(value) => Some(Ok((field.name.clone(), value))),
                            Err(err) => Some(Err(err)),
                        }
                    }
                    None => {
                        if field.is_required() {
                            Some(Err(ValidationError::required_argument_missing(
                                selection_path.segments(),
                                argument_path.segments(),
                                &conversions::input_types_to_input_type_descriptions(field.field_types()),
                            )))
                        } else {
                            None
                        }
                    }
                }
            })
            .collect::<QueryParserResult<Vec<(_, ParsedInputValue<'a>)>>>()?;

        // Checks all fields on the provided input object. This will catch extra
        // or unknown fields and parsing errors.
        let mut map = object
            .into_iter()
            .map(|(field_name, value)| {
                let field = schema_fields.get(field_name.as_str()).ok_or_else(|| {
                    ValidationError::unknown_input_field(
                        selection_path.segments(),
                        argument_path.add(field_name.clone()).segments(),
                        conversions::schema_input_object_type_to_input_type_description(schema_object),
                    )
                })?;

                let argument_path = argument_path.add(field.name.clone().into_owned());
                let parsed = self.parse_input_value(
                    selection_path.clone(),
                    argument_path,
                    value,
                    field.field_types(),
                    query_schema,
                    field.is_parameterizable(),
                )?;

                Ok((Cow::Owned(field_name), parsed))
            })
            .collect::<QueryParserResult<ParsedInputMap<'a>>>()?;

        map.extend(defaults);

        // Ensure the constraints are upheld. If any `fields` are specified, then the constraints should be upheld against those only.
        // If no `fields` are specified, then the constraints should be upheld against all fields of the object.
        let num_fields = schema_object
            .constraints
            .fields
            .as_ref()
            .cloned()
            .map(|fields| {
                fields.iter().fold(0, |mut acc, field| {
                    if map.contains_key(field) {
                        acc += 1;
                    }

                    acc
                })
            })
            .unwrap_or(map.len());

        let too_many = schema_object
            .constraints
            .max_num_fields
            .map(|max| num_fields > max)
            .unwrap_or(false);
        if too_many {
            return Err(ValidationError::too_many_fields_given(
                selection_path.segments(),
                argument_path.segments(),
                schema_object.constraints.min_num_fields,
                schema_object.constraints.max_num_fields,
                schema_object.constraints.fields.as_ref().cloned(),
                num_fields,
                &conversions::schema_input_object_type_to_input_type_description(schema_object),
            ));
        }

        let some_missing = schema_object
            .constraints
            .min_num_fields
            .map(|min| num_fields < min)
            .unwrap_or(false);
        if some_missing {
            return Err(ValidationError::some_fields_missing(
                selection_path.segments(),
                argument_path.segments(),
                schema_object.constraints.min_num_fields,
                schema_object.constraints.max_num_fields,
                schema_object.constraints.fields.as_ref().cloned(),
                num_fields,
                &conversions::schema_input_object_type_to_input_type_description(schema_object),
            ));
        }

        map.set_tag(schema_object.tag().cloned());

        Ok(map)
    }
}

fn prisma_value_type_matches_scalar_type(pv_type: &PrismaValueType, scalar_type: ScalarType) -> bool {
    match pv_type {
        PrismaValueType::String => matches!(scalar_type, ScalarType::String | ScalarType::UUID),
        PrismaValueType::Boolean => scalar_type == ScalarType::Boolean,
        PrismaValueType::Enum => scalar_type == ScalarType::String,
        PrismaValueType::Int => matches!(scalar_type, ScalarType::Int | ScalarType::BigInt | ScalarType::Float),
        PrismaValueType::Uuid => matches!(scalar_type, ScalarType::UUID | ScalarType::String),
        PrismaValueType::List(prisma_value_type) => {
            matches!(**prisma_value_type, PrismaValueType::Json | PrismaValueType::Object)
                && scalar_type == ScalarType::JsonList
        }
        PrismaValueType::Json | PrismaValueType::Object => scalar_type == ScalarType::Json,
        PrismaValueType::DateTime => scalar_type == ScalarType::DateTime,
        PrismaValueType::Float => matches!(scalar_type, ScalarType::Float | ScalarType::Decimal),
        PrismaValueType::BigInt => scalar_type == ScalarType::BigInt,
        PrismaValueType::Bytes => scalar_type == ScalarType::Bytes,
        PrismaValueType::Any => true,
    }
}

#[inline(never)]
fn invalid_argument_type_error(
    selection_path: &Path,
    argument_path: &Path,
    input_type: &InputType<'_>,
    argument_value: &ArgumentValue,
) -> ValidationError {
    ValidationError::invalid_argument_type(
        selection_path.segments(),
        argument_path.segments(),
        conversions::input_type_to_argument_description(argument_path.last().unwrap_or_default(), input_type),
        conversions::argument_value_to_type_name(argument_value),
    )
}

#[inline(never)]
fn unexpected_placeholder_error(
    selection_path: &Path,
    argument_path: &Path,
    placeholder: &Placeholder,
    input_type: &str,
) -> ValidationError {
    ValidationError::invalid_argument_value(
        selection_path.segments(),
        argument_path.segments(),
        format!("Placeholder<{}>", placeholder.r#type),
        input_type,
        Some("The query was incorrectly parameterized by Prisma Client. This is a bug".into()),
    )
}

pub(crate) mod conversions {
    use std::borrow::Cow;

    use crate::{
        ArgumentValue,
        schema::{InputType, OutputType},
    };
    use query_structure::{Placeholder, PrismaValue};
    use schema::InnerOutputType;
    use user_facing_errors::query_engine::validation::{self, InputTypeDescription};

    /// Converts an schema object to the narrower validation::OutputTypeDescription
    /// representation of an output field that is part of a validation error information.
    pub(crate) fn schema_object_to_output_type_description(
        o: &schema::ObjectType<'_>,
    ) -> validation::OutputTypeDescription {
        let name = o.name();
        let fields: Vec<validation::OutputTypeDescriptionField> = o
            .get_fields()
            .iter()
            .map(|field| {
                let name = field.name();
                let type_name = to_simplified_output_type_name(field.field_type());
                let is_relation = field.maps_to_relation();

                validation::OutputTypeDescriptionField::new(name.clone().into_owned(), type_name, is_relation)
            })
            .collect();
        validation::OutputTypeDescription::new(name, fields)
    }

    pub(crate) fn input_types_to_input_type_descriptions(
        input_types: &[schema::InputType<'_>],
    ) -> Vec<validation::InputTypeDescription> {
        input_types.iter().map(input_type_to_input_type_description).collect()
    }

    fn input_type_to_input_type_description(input_type: &InputType<'_>) -> InputTypeDescription {
        match input_type {
            InputType::Scalar(s) => InputTypeDescription::Scalar { name: s.to_string() },
            InputType::Enum(e) => InputTypeDescription::Enum { name: e.name() },
            InputType::List(l) => InputTypeDescription::List {
                element_type: Box::new(input_type_to_input_type_description(l.as_ref())),
            },
            InputType::Object(object) => schema_input_object_type_to_input_type_description(object),
        }
    }

    pub(crate) fn schema_input_object_type_to_input_type_description(
        i: &schema::InputObjectType<'_>,
    ) -> validation::InputTypeDescription {
        let name = i.identifier.name();
        let fields: Vec<validation::InputTypeDescriptionField> = i
            .get_fields()
            .iter()
            .map(|field| {
                let name = field.name.clone();
                let type_names: Vec<_> = field.field_types().iter().map(to_simplified_input_type_name).collect();
                validation::InputTypeDescriptionField::new(name.clone().into_owned(), type_names, field.is_required())
            })
            .collect();
        validation::InputTypeDescription::new_object(name, fields)
    }

    pub(crate) fn schema_arguments_to_argument_description_vec<'a>(
        arguments: impl Iterator<Item = schema::InputField<'a>>,
    ) -> Vec<validation::ArgumentDescription<'a>> {
        arguments
            .map(|input_field_ref| {
                let type_names = input_field_ref
                    .field_types()
                    .iter()
                    .map(|t| Cow::Owned(to_simplified_input_type_name(t)))
                    .collect();
                validation::ArgumentDescription::new(input_field_ref.name, type_names)
            })
            .collect::<Vec<_>>()
    }

    pub(crate) fn input_type_to_argument_description<'a>(
        arg_name: &'a str,
        input_type: &InputType<'_>,
    ) -> validation::ArgumentDescription<'a> {
        validation::ArgumentDescription::new(arg_name, vec![Cow::Owned(to_simplified_input_type_name(input_type))])
    }

    pub(crate) fn argument_value_to_type_name(value: &ArgumentValue) -> String {
        match value {
            ArgumentValue::Scalar(pv) => prisma_value_to_type_name(pv),
            ArgumentValue::Object(_) => "Object".to_string(),
            ArgumentValue::List(v) => {
                format!("({})", itertools::join(v.iter().map(argument_value_to_type_name), ", "))
            }
            ArgumentValue::FieldRef(_) => "FieldRef".to_string(),
            ArgumentValue::Raw(_) => "JSON".to_string(),
        }
    }

    fn prisma_value_to_type_name(pv: &PrismaValue) -> String {
        match pv {
            PrismaValue::String(_) => "String".to_string(),
            PrismaValue::Boolean(_) => "Boolean".to_string(),
            PrismaValue::Enum(_) => "Enum".to_string(),
            PrismaValue::Int(_) => "Int".to_string(),
            PrismaValue::Uuid(_) => "UUID".to_string(),
            PrismaValue::List(v) => {
                format!("({})", itertools::join(v.iter().map(prisma_value_to_type_name), ", "))
            }
            PrismaValue::Json(_) => "JSON".to_string(),
            PrismaValue::Object(_) => "Object".to_string(),
            PrismaValue::Null => "Null".to_string(),
            PrismaValue::DateTime(_) => "DateTime".to_string(),
            PrismaValue::Float(_) => "Float".to_string(),
            PrismaValue::BigInt(_) => "BigInt".to_string(),
            PrismaValue::Bytes(_) => "Bytes".to_string(),
            PrismaValue::Placeholder(Placeholder { r#type, .. }) => r#type.to_string(),
            PrismaValue::GeneratorCall { return_type, .. } => return_type.to_string(),
        }
    }

    fn to_simplified_input_type_name(typ: &InputType<'_>) -> String {
        match typ {
            InputType::Enum(e) => e.name(),
            InputType::List(o) => format!("{}[]", to_simplified_input_type_name(o.as_ref(),)),
            InputType::Object(object) => object.identifier.name(),
            InputType::Scalar(s) => s.to_string(),
        }
    }

    fn to_simplified_output_type_name(typ: &OutputType<'_>) -> String {
        if typ.is_list() {
            return format!(
                "{}[]",
                to_simplified_output_type_name(&OutputType::non_list(typ.inner.clone()))
            );
        }

        match &typ.inner {
            InnerOutputType::Enum(e) => e.name(),
            InnerOutputType::Object(o) => o.name(),
            InnerOutputType::Scalar(s) => s.to_string(),
        }
    }
}
#[derive(Debug, Clone, Default)]
pub(crate) struct Path {
    next: Rc<Option<(String, Path)>>,
}

impl Path {
    pub(crate) fn add(&self, segment: String) -> Self {
        Path {
            next: Rc::new(Some((segment, self.clone()))),
        }
    }

    pub(crate) fn last(&self) -> Option<&str> {
        Some(&self.next()?.0)
    }

    pub(crate) fn parent(&self) -> Self {
        self.next().map(|(_, p)| p.clone()).unwrap_or_default()
    }

    fn next(&self) -> Option<&(String, Path)> {
        (*self.next).as_ref()
    }

    pub(crate) fn segments(&self) -> Vec<&str> {
        let mut out = Vec::new();
        let mut cur = &self.next;
        while let Some((segment, next)) = cur.as_ref() {
            out.push(segment.as_str());
            cur = &next.next;
        }
        out.reverse();
        out
    }
}

impl fmt::Display for Path {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.segments().join("."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_path_segments() {
        let path = Path::default()
            .add("a".to_string())
            .add("b".to_string())
            .add("c".to_string());
        assert_eq!(path.segments(), vec!["a", "b", "c"]);
    }

    #[test]
    fn test_path_last() {
        let path = Path::default()
            .add("a".to_string())
            .add("b".to_string())
            .add("c".to_string());
        assert_eq!(path.last(), Some("c"));
    }

    #[test]
    fn test_path_parent_segments() {
        let path = Path::default()
            .add("a".to_string())
            .add("b".to_string())
            .add("c".to_string());
        assert_eq!(path.parent().segments(), vec!["a", "b"]);
    }

    #[test]
    fn test_path_walk_to_root() {
        let path = Path::default()
            .add("a".to_string())
            .add("b".to_string())
            .add("c".to_string());
        assert_eq!(path.parent().parent().parent().segments(), Vec::<&str>::new());
    }

    fn parse_int(value: &str) -> QueryParserResult<PrismaValue> {
        let decimal = BigDecimal::from_str(value).unwrap();
        QueryDocumentParser::new().parse_scalar(
            &Path::default().add("findManyUser".to_string()),
            &Path::default().add("where".to_string()).add("id".to_string()),
            PrismaValue::Float(decimal.clone()),
            ScalarType::Int,
            &ArgumentValue::float(decimal),
            true,
        )
    }

    #[test]
    fn fractional_float_is_not_truncated_to_int() {
        let err = parse_int("10.5").unwrap_err();
        assert_eq!(
            err.to_string(),
            "Invalid argument value. `10.5` is not a valid `Int`"
        );
    }

    #[test]
    fn integral_float_is_accepted_as_int() {
        assert_eq!(parse_int("10.0").unwrap(), PrismaValue::Int(10));
    }
}
