use alloc::borrow::Cow;
use alloc::sync::Arc;
use core::str::FromStr;

/// YAML schema profile controlling implicit type resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YamlSchema {
    /// No implicit resolution — every plain scalar is a string.
    Failsafe,
    /// JSON-compatible subset (no inf, nan, 0x, 0o).
    Json,
    /// YAML 1.2 Core — default behavior.
    Core,
    /// YAML 1.1 — adds legacy boolean lexemes (yes/no, on/off, y/n).
    Yaml1_1,
}

/// Extension point for custom schema resolvers.
///
/// Implement this trait to define a custom YAML schema resolution strategy.
/// The resolver is called for each plain scalar to determine its YAML type.
pub trait SchemaResolver: Send + Sync {
    /// Resolve a plain scalar value to its YAML type.
    fn resolve<'a>(&self, value: &'a str) -> YamlType<'a>;
}

/// A resolved schema: either a built-in variant (zero-cost dispatch) or a
/// custom resolver registered via [`SchemaRegistry`].
#[derive(Clone)]
pub enum Schema {
    /// No implicit resolution — every plain scalar is a string.
    Failsafe,
    /// JSON-compatible subset (no inf, nan, 0x, 0o).
    Json,
    /// YAML 1.2 Core — default behavior.
    Core,
    /// YAML 1.1 — adds legacy boolean lexemes (yes/no, on/off, y/n).
    Yaml1_1,
    /// JSON5 value resolution — the JSON grammar plus hexadecimal ints,
    /// a leading `+`, trailing-dot floats, and `Infinity` / `NaN`.
    Json5,
    /// Custom resolver registered via the registry.
    Custom(Arc<dyn SchemaResolver>),
}

impl Schema {
    /// Resolve a plain scalar value according to this schema.
    pub fn resolve<'a>(&self, value: &'a str) -> YamlType<'a> {
        match self {
            Schema::Custom(r) => r.resolve(value),
            Schema::Failsafe => resolve_schema_fn::<0>(value),
            Schema::Json => resolve_schema_fn::<1>(value),
            Schema::Core => resolve_schema_fn::<2>(value),
            Schema::Yaml1_1 => resolve_schema_fn::<3>(value),
            Schema::Json5 => resolve_schema_fn::<4>(value),
        }
    }
}

/// Parse a schema name (case-insensitive) into a built-in [`Schema`] variant.
///
/// Returns `None` for `Custom` schemas — those are looked up in the
/// [`SchemaRegistry`] by name instead.
impl FromStr for Schema {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "core" | "yaml.org,2002" | "yamlorg2002" => Ok(Schema::Core),
            "json" | "yaml.org,2002:json" => Ok(Schema::Json),
            "json5" => Ok(Schema::Json5),
            "failsafe" | "yaml.org,2002:failsafe" => Ok(Schema::Failsafe),
            "yaml1.1" | "1.1" | "yaml.org,2002:yaml1.1" => Ok(Schema::Yaml1_1),
            _ => Err(()),
        }
    }
}

/// Const-generic dispatch to a built-in resolver function. The return lifetime
/// is tied to the input slice, not to any enclosing borrow.
fn resolve_schema_fn<'a, const IDX: u8>(value: &'a str) -> YamlType<'a> {
    match IDX {
        0 => crate::schema::resolve_failsafe(value),
        1 => crate::schema::resolve_json_type(value),
        2 => crate::schema::resolve_core_type(value),
        4 => crate::schema::resolve_json5_type(value),
        _ => crate::schema::resolve_yaml11_type(value),
    }
}

impl From<YamlSchema> for Schema {
    fn from(s: YamlSchema) -> Self {
        match s {
            YamlSchema::Failsafe => Schema::Failsafe,
            YamlSchema::Json => Schema::Json,
            YamlSchema::Core => Schema::Core,
            YamlSchema::Yaml1_1 => Schema::Yaml1_1,
        }
    }
}

impl PartialEq for Schema {
    /// Built-in variants compare by kind. [`Schema::Custom`] always compares
    /// unequal to any other `Custom` (including itself) because trait objects
    /// are not comparable — two custom schemas with identical rules are still
    /// distinct. Equality is only meaningful for the built-in variants.
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Schema::Failsafe, Schema::Failsafe) => true,
            (Schema::Json, Schema::Json) => true,
            (Schema::Core, Schema::Core) => true,
            (Schema::Yaml1_1, Schema::Yaml1_1) => true,
            (Schema::Json5, Schema::Json5) => true,
            (Schema::Custom(_), Schema::Custom(_)) => false,
            _ => false,
        }
    }
}

/// YAML 1.2 type resolution for plain scalars
#[derive(Debug, Clone, PartialEq)]
pub enum YamlType<'a> {
    /// Null value
    Null,
    /// Boolean value
    Bool(bool),
    /// Integer value (decimal, octal, hex)
    Int(i64),
    /// Float value (including infinity and NaN)
    Float(f64),
    /// String value (default). Borrowed when possible to avoid allocation.
    Str(Cow<'a, str>),
}

#[cfg(test)]
impl YamlType<'_> {
    /// Check if this is a NaN value (since f64 NaN != NaN via PartialEq)
    pub fn is_nan_value(&self) -> bool {
        match self {
            YamlType::Float(v) => v.is_nan(),
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests;
