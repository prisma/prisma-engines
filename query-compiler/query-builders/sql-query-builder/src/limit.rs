use crate::{Context, model_extensions::*};
use quaint::ast::*;
use quaint::prelude::SqlFamily;
use query_structure::*;

pub fn wrap_with_limit_subquery_if_needed<'a>(
    model: &Model,
    filter_condition: ConditionTree<'a>,
    limit: Option<usize>,
    ctx: &Context,
) -> ConditionTree<'a> {
    wrap_write_filter_subquery_if_needed(model, filter_condition, limit, false, ctx)
}

/// MySQL error 1093 forbids reading the updated/deleted table in a subquery of the
/// write. Quaint works around that by wrapping the subquery in a derived table
/// (`tmp_subselect_table`). That wrap is safe for uncorrelated subqueries, but
/// MariaDB rejects correlated outer references inside derived tables (error 1054).
///
/// Selecting matching primary keys into a derived table first makes those
/// references bind to the inner `FROM`, which both MySQL and MariaDB accept.
/// Use this when the write filter can read the written table (relation filters),
/// and when a `LIMIT` already requires the same shape.
pub fn wrap_write_filter_subquery_if_needed<'a>(
    model: &Model,
    filter_condition: ConditionTree<'a>,
    limit: Option<usize>,
    force_key_set: bool,
    ctx: &Context,
) -> ConditionTree<'a> {
    if limit.is_none() && !force_key_set {
        return filter_condition;
    }

    let columns = model
        .shard_aware_primary_identifier()
        .as_scalar_fields()
        .expect("primary identifier must contain scalar fields")
        .into_iter()
        .map(|f| f.as_column(ctx))
        .collect::<Vec<_>>();

    let mut selection = Select::from_table(model.as_table(ctx))
        .columns(columns.clone())
        .so_that(filter_condition);

    if let Some(limit) = limit {
        selection = selection.limit(limit);
    }

    ConditionTree::from(Row::from(columns).in_selection(selection))
}

/// Whether a MySQL/MariaDB write whose filter may read the written table should
/// select matching keys first. See [`wrap_write_filter_subquery_if_needed`].
pub fn should_wrap_mysql_relation_write(filter: &Filter, ctx: &Context<'_>) -> bool {
    matches!(ctx.sql_family(), SqlFamily::Mysql) && filter.has_relations()
}
