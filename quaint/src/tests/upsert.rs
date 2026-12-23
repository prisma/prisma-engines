use super::test_api::*;
use crate::{connector::Queryable, prelude::*};
use quaint_test_macros::test_each_connector;

#[test_each_connector(tags("postgresql", "sqlite", "kingbase-oracle"))]
async fn upsert_on_primary_key(api: &mut dyn TestApi) -> crate::Result<()> {
    let table = api.create_temp_table("id int primary key, x int").await?;

    // Insert
    let count = api.conn().execute(upsert_on_primary_key_query(&table)).await?;

    assert_eq!(count, 1);

    let select = Select::from_table(&table);
    let row = api.conn().select(select.clone()).await?.into_single()?;

    assert_eq!(Some(1), row["id"].as_i32());
    assert_eq!(Some(1), row["x"].as_i32());

    // // Update
    let count = api.conn().execute(upsert_on_primary_key_query(&table)).await?;
    assert_eq!(count, 1);

    let row = api.conn().select(select).await?.into_single()?;

    assert_eq!(Some(1), row["id"].as_i32());
    assert_eq!(Some(2), row["x"].as_i32());

    Ok(())
}

fn upsert_on_primary_key_query(table: &str) -> Query<'_> {
    let update = Update::table(table).set("x", 2).so_that((table, "id").equals(1));

    let insert: Insert = Insert::single_into(table).value("id", 1).value("x", 1).into();

    insert
        .on_conflict(OnConflict::Update(update, Vec::from(["id".into()])))
        .into()
}

#[test_each_connector(tags("postgresql", "sqlite", "kingbase-oracle"))]
async fn upsert_on_unique_field(api: &mut dyn TestApi) -> crate::Result<()> {
    let table = api.create_temp_table("id int primary key, x int UNIQUE, y int").await?;

    // Insert
    let count = api.conn().execute(upsert_on_unique_field_query(&table)).await?;

    assert_eq!(count, 1);

    let select = Select::from_table(&table);
    let row = api.conn().select(select.clone()).await?.into_single()?;

    assert_eq!(Some(1), row["id"].as_i32());
    assert_eq!(Some(1), row["x"].as_i32());
    assert_eq!(Some(1), row["y"].as_i32());

    // Update
    let count = api.conn().execute(upsert_on_unique_field_query(&table)).await?;
    assert_eq!(count, 1);

    let row = api.conn().select(select).await?.into_single()?;

    assert_eq!(Some(1), row["id"].as_i32());
    assert_eq!(Some(1), row["x"].as_i32());
    assert_eq!(Some(2), row["y"].as_i32());

    Ok(())
}

fn upsert_on_unique_field_query(table: &str) -> Query<'_> {
    let update = Update::table(table).set("y", 2).so_that((table, "id").equals(1));

    let insert: Insert = Insert::single_into(table)
        .value("id", 1)
        .value("x", 1)
        .value("y", 1)
        .into();

    insert
        .on_conflict(OnConflict::Update(update, Vec::from(["x".into()])))
        .into()
}

#[test_each_connector(tags("postgresql", "sqlite", "kingbase-oracle"))]
async fn upsert_on_multiple_unique_fields(api: &mut dyn TestApi) -> crate::Result<()> {
    let table = api
        .create_temp_table("id int primary key, x int, y int, CONSTRAINT ux_x_y UNIQUE (x, y)")
        .await?;

    // Insert
    let count = api
        .conn()
        .execute(upsert_on_multiple_unique_fields_query(&table))
        .await?;

    assert_eq!(count, 1);

    let select = Select::from_table(&table);
    let row = api.conn().select(select.clone()).await?.into_single()?;

    assert_eq!(Some(1), row["id"].as_i32());
    assert_eq!(Some(1), row["x"].as_i32());
    assert_eq!(Some(1), row["y"].as_i32());

    // Update
    let count = api
        .conn()
        .execute(upsert_on_multiple_unique_fields_query(&table))
        .await?;
    assert_eq!(count, 1);

    let row = api.conn().select(select).await?.into_single()?;

    assert_eq!(Some(1), row["id"].as_i32());
    assert_eq!(Some(1), row["x"].as_i32());
    assert_eq!(Some(2), row["y"].as_i32());

    Ok(())
}

fn upsert_on_multiple_unique_fields_query(table: &str) -> Query<'_> {
    let update = Update::table(table).set("y", 2).so_that((table, "id").equals(1));

    let insert: Insert = Insert::single_into(table)
        .value("id", 1)
        .value("x", 1)
        .value("y", 1)
        .into();

    insert
        .on_conflict(OnConflict::Update(update, Vec::from(["x".into(), "y".into()])))
        .into()
}

#[test_each_connector(tags("kingbase-oracle"))]
async fn issue_28_batch_skip_duplicates_returns_only_inserted_rows(api: &mut dyn TestApi) -> crate::Result<()> {
    let table = api.create_temp_table("id int primary key, name varchar(100)").await?;
    api.conn()
        .execute(Insert::single_into(&table).value("id", 1).value("name", "kept").into())
        .await?;
    let insert: Insert<'_> = Insert::multi_into(&table, ["id", "name"])
        .values((1, "ignored"))
        .values((2, "second"))
        .values((2, "also ignored"))
        .values((3, "third"))
        .into();
    let rows = api
        .conn()
        .query(
            insert
                .on_conflict(OnConflict::DoNothing)
                .returning(["id", "name"])
                .into(),
        )
        .await?;
    let mut returned = rows
        .into_iter()
        .map(|row| (row["id"].as_i32().unwrap(), row["name"].as_str().unwrap().to_owned()))
        .collect::<Vec<_>>();
    returned.sort();
    assert_eq!(returned, vec![(2, "second".to_owned()), (3, "third".to_owned())]);
    let original = api
        .conn()
        .select(Select::from_table(&table).so_that("id".equals(1)))
        .await?
        .into_single()?;
    assert_eq!(original["name"].as_str(), Some("kept"));
    Ok(())
}

#[test_each_connector(tags("kingbase-oracle"))]
async fn issue_28_native_upsert_where_returns_inserted_and_updated_rows(api: &mut dyn TestApi) -> crate::Result<()> {
    let table = api.create_temp_table("id int primary key, name varchar(100)").await?;
    for (name, filter, expected) in [
        ("created", 1, Some("created")),
        ("updated", 1, Some("updated")),
        ("ignored", 99, None),
    ] {
        let insert: Insert<'_> = Insert::single_into(&table).value("id", 1).value("name", name).into();
        let update = Update::table(&table)
            .set("name", name)
            .so_that((&table, "id").equals(filter));
        let rows = api
            .conn()
            .query(
                insert
                    .on_conflict(OnConflict::Update(update, vec!["id".into()]))
                    .returning(["id", "name"])
                    .into(),
            )
            .await?;
        match expected {
            Some(name) => {
                let row = rows.into_single()?;
                assert_eq!(row["id"].as_i32(), Some(1));
                assert_eq!(row["name"].as_str(), Some(name));
            }
            None => assert!(rows.is_empty()),
        }
    }
    let row = api.conn().select(Select::from_table(&table)).await?.into_single()?;
    assert_eq!(row["name"].as_str(), Some("updated"));
    Ok(())
}

#[test_each_connector(tags("kingbase-oracle"))]
async fn issue_28_native_upsert_can_change_conflict_key_and_return_it(api: &mut dyn TestApi) -> crate::Result<()> {
    let table = api.create_temp_table("id int primary key, name varchar(100)").await?;
    api.conn()
        .execute(
            Insert::single_into(&table)
                .value("id", 1)
                .value("name", "original")
                .into(),
        )
        .await?;
    let insert: Insert<'_> = Insert::single_into(&table)
        .value("id", 1)
        .value("name", "ignored")
        .into();
    let update = Update::table(&table).set("id", 2).set("name", "moved");
    let row = api
        .conn()
        .query(
            insert
                .on_conflict(OnConflict::Update(update, vec!["id".into()]))
                .returning(["id", "name"])
                .into(),
        )
        .await?
        .into_single()?;
    assert_eq!(row["id"].as_i32(), Some(2));
    assert_eq!(row["name"].as_str(), Some("moved"));
    assert!(
        api.conn()
            .select(Select::from_table(&table).so_that("id".equals(1)))
            .await?
            .is_empty()
    );
    Ok(())
}

#[test_each_connector(tags("kingbase-oracle"))]
async fn issue_28_empty_native_upsert_preserves_conflicts_and_returns_new_rows(
    api: &mut dyn TestApi,
) -> crate::Result<()> {
    let table = api.create_temp_table("id int primary key, name varchar(100)").await?;
    api.conn()
        .execute(Insert::single_into(&table).value("id", 1).value("name", "kept").into())
        .await?;
    for id in [1, 2] {
        let insert: Insert<'_> = Insert::single_into(&table).value("id", id).value("name", "new").into();
        let rows = api
            .conn()
            .query(
                insert
                    .on_conflict(OnConflict::Update(Update::table(&table), vec!["id".into()]))
                    .returning(["id", "name"])
                    .into(),
            )
            .await?;
        if id == 1 {
            assert!(rows.is_empty());
        } else {
            let row = rows.into_single()?;
            assert_eq!(row["id"].as_i32(), Some(2));
            assert_eq!(row["name"].as_str(), Some("new"));
        }
    }
    let row = api
        .conn()
        .select(Select::from_table(&table).so_that("id".equals(1)))
        .await?
        .into_single()?;
    assert_eq!(row["name"].as_str(), Some("kept"));
    Ok(())
}
