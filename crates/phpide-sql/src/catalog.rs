//! What the editor knows of a database to complete and check SQL: schemas,
//! tables and views with their columns and foreign keys, routines. Built by
//! the IDE from its cached catalog (no connection needed).

/// A database's objects, as far as they were read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Catalog {
    pub schemas: Vec<CatalogSchema>,
    /// Where unqualified names resolve, in order (the console's schema,
    /// then the server's default).
    pub search_path: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CatalogSchema {
    pub name: String,
    /// Whether its objects were read (an unread schema checks nothing).
    pub loaded: bool,
    pub tables: Vec<CatalogTable>,
    pub routines: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CatalogTable {
    pub name: String,
    pub view: bool,
    pub columns: Vec<CatalogColumn>,
    pub foreign_keys: Vec<CatalogForeignKey>,
    pub comment: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CatalogColumn {
    pub name: String,
    pub type_name: String,
    pub nullable: bool,
    pub primary_key: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CatalogForeignKey {
    pub columns: Vec<String>,
    /// The referenced table's schema (`None`: the same one).
    pub schema: Option<String>,
    pub table: String,
    pub referenced: Vec<String>,
}

/// Exact match first, then any case (unquoted names fold).
fn find<'a, T>(items: &'a [T], name: &str, key: impl Fn(&T) -> &str) -> Option<&'a T> {
    items.iter().find(|item| key(item) == name).or_else(|| {
        items
            .iter()
            .find(|item| key(item).eq_ignore_ascii_case(name))
    })
}

impl Catalog {
    pub fn schema(&self, name: &str) -> Option<&CatalogSchema> {
        find(&self.schemas, name, |schema| schema.name.as_str())
    }

    /// `schema.table`, or `table` along the search path.
    pub fn table(
        &self,
        schema: Option<&str>,
        name: &str,
    ) -> Option<(&CatalogSchema, &CatalogTable)> {
        match schema {
            Some(schema) => {
                let schema = self.schema(schema)?;
                Some((schema, schema.table(name)?))
            }
            None => self
                .search_path
                .iter()
                .filter_map(|schema| self.schema(schema))
                .find_map(|schema| Some((schema, schema.table(name)?))),
        }
    }

    /// Whether a name in `schema` (or along the search path) can be checked:
    /// the schema was read.
    pub fn knows(&self, schema: Option<&str>) -> bool {
        match schema {
            Some(schema) => self.schema(schema).is_some_and(|s| s.loaded),
            None => {
                !self.search_path.is_empty()
                    && self
                        .search_path
                        .iter()
                        .all(|schema| self.schema(schema).is_some_and(|s| s.loaded))
            }
        }
    }

    /// The schemas along the search path that exist.
    pub fn path_schemas(&self) -> impl Iterator<Item = &CatalogSchema> {
        self.search_path
            .iter()
            .filter_map(|schema| self.schema(schema))
    }
}

impl CatalogSchema {
    pub fn table(&self, name: &str) -> Option<&CatalogTable> {
        find(&self.tables, name, |table| table.name.as_str())
    }
}

impl CatalogTable {
    pub fn column(&self, name: &str) -> Option<&CatalogColumn> {
        find(&self.columns, name, |column| column.name.as_str())
    }
}
