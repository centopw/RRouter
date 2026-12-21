use crate::backend::{DbRow, DbTx};
use crate::db_params;
use crate::store::{now, Store};
use rrouter_core::{Error, Result};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptTemplate {
    pub id: String,
    pub name: String,
    pub body: String,
    pub version: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptTemplateVersion {
    pub version: i64,
    pub body: String,
    pub created_at: i64,
}

impl Store {
    pub async fn create_template(&self, name: &str, body: &str) -> Result<PromptTemplate> {
        let name_owned = name.to_string();
        let body_owned = body.to_string();
        self.write(move |s| -> Result<PromptTemplate> {
            let name = name_owned.as_str();
            let body = body_owned.as_str();

            validate_template(name, body)?;
            let id = Uuid::new_v4().to_string();
            let now = now();
            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            let taken: Option<String> = tx.query_optional(
                "SELECT id FROM prompt_templates WHERE name = ?1",
                db_params![name],
                |r| r.get(0),
            )?;
            if taken.is_some() {
                return Err(Error::BadRequest(format!(
                    "template name already exists: {name}"
                )));
            }
            tx.execute(
                "INSERT INTO prompt_templates (id, name, body, version, created_at, updated_at) \
                 VALUES (?1, ?2, ?3, 1, ?4, ?4)",
                db_params![id.as_str(), name, body, now],
            )?;
            insert_template_version(&mut tx, &id, 1, body, now)?;
            tx.commit()?;
            Ok(PromptTemplate {
                id,
                name: name.to_string(),
                body: body.to_string(),
                version: 1,
                created_at: now,
                updated_at: now,
            })
        })
        .await
    }

    pub async fn get_template(&self, id: &str) -> Result<Option<PromptTemplate>> {
        let id_owned = id.to_string();
        self.write(move |s| -> Result<Option<PromptTemplate>> {
            let id = id_owned.as_str();

            let mut conn = s.db_conn()?;
            conn.query_optional(
                &format!("SELECT {TEMPLATE_COLUMNS} FROM prompt_templates WHERE id = ?1"),
                db_params![id],
                row_to_template,
            )
        })
        .await
    }

    pub async fn get_template_by_name(&self, name: &str) -> Result<Option<PromptTemplate>> {
        let name_owned = name.to_string();
        self.write(move |s| -> Result<Option<PromptTemplate>> {
            let name = name_owned.as_str();

            let mut conn = s.db_conn()?;
            conn.query_optional(
                &format!("SELECT {TEMPLATE_COLUMNS} FROM prompt_templates WHERE name = ?1"),
                db_params![name],
                row_to_template,
            )
        })
        .await
    }

    pub async fn list_templates(&self) -> Result<Vec<PromptTemplate>> {
        self.write(move |s| -> Result<Vec<PromptTemplate>> {
            let mut conn = s.db_conn()?;
            conn.query_all(
                &format!("SELECT {TEMPLATE_COLUMNS} FROM prompt_templates ORDER BY name ASC"),
                db_params![],
                row_to_template,
            )
        })
        .await
    }

    pub async fn update_template(
        &self,
        id: &str,
        name: Option<&str>,
        body: &str,
    ) -> Result<PromptTemplate> {
        let id_owned = id.to_string();
        let name_owned = name.map(str::to_owned);
        let body_owned = body.to_string();
        self.write(move |s| -> Result<PromptTemplate> {
            let id = id_owned.as_str();
            let name = name_owned.as_deref();
            let body = body_owned.as_str();

            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            let existing: Option<PromptTemplate> = tx.query_optional(
                &format!("SELECT {TEMPLATE_COLUMNS} FROM prompt_templates WHERE id = ?1"),
                db_params![id],
                row_to_template,
            )?;
            let Some(mut row) = existing else {
                return Err(Error::NotFound(format!("template {id}")));
            };
            let name = name.unwrap_or(&row.name);
            validate_template(name, body)?;
            if name != row.name {
                let conflict: Option<String> = tx.query_optional(
                    "SELECT id FROM prompt_templates WHERE name = ?1 AND id <> ?2",
                    db_params![name, id],
                    |r| r.get(0),
                )?;
                if conflict.is_some() {
                    return Err(Error::BadRequest(format!(
                        "template name already exists: {name}"
                    )));
                }
                row.name = name.to_string();
            }
            if body != row.body {
                row.version += 1;
                row.body = body.to_string();
                row.updated_at = now();
                insert_template_version(&mut tx, id, row.version, body, row.updated_at)?;
            }
            tx.execute(
                "UPDATE prompt_templates SET name = ?2, body = ?3, version = ?4, updated_at = ?5 \
                 WHERE id = ?1",
                db_params![
                    id,
                    row.name.as_str(),
                    row.body.as_str(),
                    row.version,
                    row.updated_at
                ],
            )?;
            tx.commit()?;
            Ok(row)
        })
        .await
    }

    pub async fn delete_template(&self, id: &str) -> Result<bool> {
        let id_owned = id.to_string();
        self.write(move |s| -> Result<bool> {
            let id = id_owned.as_str();

            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            tx.execute(
                "DELETE FROM prompt_template_versions WHERE template_id = ?1",
                db_params![id],
            )?;
            let deleted =
                tx.execute("DELETE FROM prompt_templates WHERE id = ?1", db_params![id])?;
            tx.commit()?;
            Ok(deleted > 0)
        })
        .await
    }

    pub async fn template_versions(&self, id: &str) -> Result<Vec<PromptTemplateVersion>> {
        let id_owned = id.to_string();
        self.write(move |s| -> Result<Vec<PromptTemplateVersion>> {
            let id = id_owned.as_str();

            let mut conn = s.db_conn()?;
            conn.query_all(
                "SELECT version, body, created_at FROM prompt_template_versions \
                 WHERE template_id = ?1 ORDER BY version DESC",
                db_params![id],
                |r| {
                    Ok(PromptTemplateVersion {
                        version: r.get(0)?,
                        body: r.get(1)?,
                        created_at: r.get(2)?,
                    })
                },
            )
        })
        .await
    }
}

const TEMPLATE_COLUMNS: &str = "id, name, body, version, created_at, updated_at";

const TEMPLATE_NAME_MAX: usize = 100;

const TEMPLATE_BODY_MAX: usize = 100_000;

fn validate_template(name: &str, body: &str) -> Result<()> {
    if name.trim().is_empty() {
        return Err(Error::BadRequest("template name is required".to_string()));
    }
    if name.chars().count() > TEMPLATE_NAME_MAX {
        return Err(Error::BadRequest(format!(
            "template name must be at most {TEMPLATE_NAME_MAX} characters"
        )));
    }
    if body.chars().count() > TEMPLATE_BODY_MAX {
        return Err(Error::BadRequest(format!(
            "template body must be at most {TEMPLATE_BODY_MAX} characters"
        )));
    }
    Ok(())
}

fn row_to_template(r: &DbRow<'_>) -> Result<PromptTemplate> {
    Ok(PromptTemplate {
        id: r.get(0)?,
        name: r.get(1)?,
        body: r.get(2)?,
        version: r.get(3)?,
        created_at: r.get(4)?,
        updated_at: r.get(5)?,
    })
}

fn insert_template_version(
    tx: &mut DbTx<'_>,
    template_id: &str,
    version: i64,
    body: &str,
    created_at: i64,
) -> Result<()> {
    tx.execute(
        "INSERT INTO prompt_template_versions (template_id, version, body, created_at) \
         VALUES (?1, ?2, ?3, ?4)",
        db_params![template_id, version, body, created_at],
    )?;
    Ok(())
}
