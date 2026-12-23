//! JSON to Avro binary, through apache-avro's schema-aware serializer.

use std::collections::HashMap;

use apache_avro::Schema;
use apache_avro::schema::{InnerDecimalSchema, ResolvedSchema, UuidSchema};
use apache_avro::writer::datum::GenericDatumWriter;
use serde::ser::{Error as _, Serialize, SerializeMap, SerializeSeq, Serializer};
use serde_json::{Map, Value, json};

#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
#[error("{0}")]
pub struct AvroError(String);

/// A parsed schema: the root first, then the schemas it references by name.
#[derive(Debug, Clone)]
pub struct AvroSchema {
    schemas: Vec<Schema>,
}

type Names<'a> = HashMap<String, (&'a Schema, Option<String>)>;

impl AvroSchema {
    pub fn parse(text: &str) -> Result<Self, AvroError> {
        Self::parse_all(&[text.to_owned()])
    }

    /// Parses `texts` together; the first is the root, the rest are what it references.
    pub fn parse_all(texts: &[String]) -> Result<Self, AvroError> {
        let invalid =
            |detail: &dyn std::fmt::Display| AvroError(format!("invalid Avro schema: {detail}"));
        let (root, rest) = texts.split_first().ok_or_else(|| invalid(&"it is empty"))?;
        // the root may be unnamed (`"string"`), which `parse_list` does not accept
        let (root, referenced) =
            Schema::parse_str_with_list(root, rest).map_err(|e| invalid(&e))?;
        let mut schemas = vec![root];
        schemas.extend(referenced);
        Ok(Self { schemas })
    }

    pub fn root(&self) -> &Schema {
        &self.schemas[0]
    }

    pub fn all(&self) -> &[Schema] {
        &self.schemas
    }

    fn names(&self) -> Names<'_> {
        let mut names = Names::new();
        for schema in &self.schemas {
            collect(schema, None, &mut names);
        }
        names
    }

    /// Encodes `value` as bare Avro binary with apache-avro's [`GenericDatumWriter`].
    ///
    /// `human_readable` is what the writer tells `Serialize` implementations, for this value
    /// only; `false` is apache-avro's default and the recommended setting for Avro.
    pub fn encode(&self, value: &Value, human_readable: bool) -> Result<Vec<u8>, AvroError> {
        let failed = |e: apache_avro::Error| AvroError(format!("cannot encode the value: {e}"));
        let names = self.names();
        let typed = Typed {
            walker: Walker { names: &names },
            schema: self.root(),
            ns: None,
            value,
        };
        GenericDatumWriter::builder(self.root())
            .schemata(self.resolution_order())
            .map_err(failed)?
            .human_readable(human_readable)
            .build()
            .map_err(failed)?
            .write_ser_to_vec(&typed)
            .map_err(failed)
    }

    /// The schemas ordered so each comes after those it references, as apache-avro resolves
    /// a reference only after its definition. Those that never resolve go last, so the writer
    /// names the missing reference.
    fn resolution_order(&self) -> Vec<&Schema> {
        let mut ordered: Vec<&Schema> = Vec::new();
        let mut pending: Vec<&Schema> = self.schemas.iter().collect();
        loop {
            let before = pending.len();
            pending.retain(|schema| {
                let mut attempt = ordered.clone();
                attempt.push(schema);
                let resolves = ResolvedSchema::new_with_schemata(attempt).is_ok();
                if resolves {
                    ordered.push(schema);
                }
                !resolves
            });
            if pending.is_empty() || pending.len() == before {
                break;
            }
        }
        ordered.extend(pending);
        ordered
    }

    /// A JSON value to start editing from: defaults where the schema has them, else a zero
    /// value per type.
    pub fn skeleton(&self) -> String {
        let names = self.names();
        let value = Walker { names: &names }.skeleton(self.root(), None, &mut Vec::new());
        serde_json::to_string_pretty(&value).unwrap_or_default()
    }
}

fn collect<'a>(schema: &'a Schema, ns: Option<&str>, names: &mut Names<'a>) {
    let mut named = |full: String| {
        names.insert(full.clone(), (schema, namespace_of(&full)));
        full
    };
    match schema {
        Schema::Record(r) => {
            let full = named(r.name.fully_qualified_name(ns).to_string());
            let inner = namespace_of(&full);
            for field in &r.fields {
                collect(&field.schema, inner.as_deref(), names);
            }
        }
        Schema::Enum(e) => {
            named(e.name.fully_qualified_name(ns).to_string());
        }
        Schema::Fixed(f) | Schema::Duration(f) => {
            named(f.name.fully_qualified_name(ns).to_string());
        }
        Schema::Decimal(d) => {
            if let InnerDecimalSchema::Fixed(f) = &d.inner {
                named(f.name.fully_qualified_name(ns).to_string());
            }
        }
        Schema::Uuid(UuidSchema::Fixed(f)) => {
            named(f.name.fully_qualified_name(ns).to_string());
        }
        Schema::Array(a) => collect(&a.items, ns, names),
        Schema::Map(m) => collect(&m.types, ns, names),
        Schema::Union(u) => {
            for variant in u.variants() {
                collect(variant, ns, names);
            }
        }
        _ => {}
    }
}

fn namespace_of(full: &str) -> Option<String> {
    full.rsplit_once('.').map(|(ns, _)| ns.to_owned())
}

struct Walker<'a> {
    names: &'a Names<'a>,
}

impl<'a> Walker<'a> {
    fn resolve(
        &self,
        schema: &'a Schema,
        ns: Option<&str>,
    ) -> Option<(&'a Schema, Option<String>)> {
        let Schema::Ref { name } = schema else {
            return Some((schema, ns.map(str::to_owned)));
        };
        let qualified = name.fully_qualified_name(ns).to_string();
        self.names
            .get(&qualified)
            .or_else(|| self.names.get(&name.to_string()))
            .cloned()
    }

    /// The union variant `value` belongs to, if any.
    fn pick(&self, variants: &'a [Schema], ns: Option<&str>, value: &Value) -> Option<&'a Schema> {
        variants.iter().find(|variant| {
            let Some((schema, _)) = self.resolve(variant, ns) else {
                return false;
            };
            match (schema, value) {
                (Schema::Null, Value::Null) | (Schema::Boolean, Value::Bool(_)) => true,
                (Schema::Int | Schema::Date | Schema::TimeMillis, Value::Number(n)) => {
                    n.as_i64().is_some_and(|v| i32::try_from(v).is_ok())
                }
                (
                    Schema::Long
                    | Schema::TimeMicros
                    | Schema::TimestampMillis
                    | Schema::TimestampMicros
                    | Schema::TimestampNanos
                    | Schema::LocalTimestampMillis
                    | Schema::LocalTimestampMicros
                    | Schema::LocalTimestampNanos,
                    Value::Number(n),
                ) => n.as_i64().is_some(),
                (Schema::Float | Schema::Double, Value::Number(_)) => true,
                (Schema::Enum(e), Value::String(s)) => e.symbols.contains(s),
                (
                    Schema::String
                    | Schema::Bytes
                    | Schema::Fixed(_)
                    | Schema::Uuid(_)
                    | Schema::Decimal(_),
                    Value::String(_),
                ) => true,
                (Schema::Array(_), Value::Array(_)) => true,
                (Schema::Map(_) | Schema::Record(_), Value::Object(_)) => true,
                _ => false,
            }
        })
    }

    /// `open` holds the records being built, so a recursive type ends.
    fn skeleton(&self, schema: &'a Schema, ns: Option<&str>, open: &mut Vec<String>) -> Value {
        let Some((schema, ns)) = self.resolve(schema, ns) else {
            return Value::Null;
        };
        let ns = ns.as_deref();
        match schema {
            Schema::Boolean => json!(false),
            Schema::Int
            | Schema::Long
            | Schema::Date
            | Schema::TimeMillis
            | Schema::TimeMicros
            | Schema::TimestampMillis
            | Schema::TimestampMicros
            | Schema::TimestampNanos
            | Schema::LocalTimestampMillis
            | Schema::LocalTimestampMicros
            | Schema::LocalTimestampNanos => json!(0),
            Schema::Float | Schema::Double => json!(0.0),
            Schema::String | Schema::Bytes => json!(""),
            Schema::Fixed(f) => json!("\u{0}".repeat(f.size)),
            Schema::Uuid(_) => json!("00000000-0000-0000-0000-000000000000"),
            Schema::Decimal(_) => json!("0"),
            Schema::Duration(_) => json!({"months": 0, "days": 0, "millis": 0}),
            Schema::Enum(e) => json!(e.default.as_ref().or(e.symbols.first())),
            Schema::Array(_) => json!([]),
            Schema::Map(_) => json!({}),
            Schema::Union(u) => {
                let variants = u.variants();
                if variants.iter().any(|v| matches!(v, Schema::Null)) {
                    Value::Null
                } else {
                    variants
                        .first()
                        .map_or(Value::Null, |v| self.skeleton(v, ns, open))
                }
            }
            Schema::Record(record) => {
                let name = record.name.to_string();
                if open.contains(&name) {
                    return Value::Null;
                }
                open.push(name);
                let mut object = Map::new();
                for field in &record.fields {
                    let value = match &field.default {
                        Some(default) => default.clone(),
                        None => self.skeleton(&field.schema, ns, open),
                    };
                    object.insert(field.name.clone(), value);
                }
                open.pop();
                Value::Object(object)
            }
            _ => Value::Null,
        }
    }
}

/// A JSON value paired with the schema it is written as. `serde_json::Value` serializes every
/// integer as `u64` or `i64`, which apache-avro's serializer maps only to `fixed` or `long`;
/// this serializes each number as the width its schema asks for.
struct Typed<'a> {
    walker: Walker<'a>,
    schema: &'a Schema,
    ns: Option<String>,
    value: &'a Value,
}

impl<'a> Typed<'a> {
    fn child(&self, schema: &'a Schema, ns: Option<&str>, value: &'a Value) -> Typed<'a> {
        Typed {
            walker: Walker {
                names: self.walker.names,
            },
            schema,
            ns: ns.map(str::to_owned),
            value,
        }
    }
}

impl Serialize for Typed<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let Some((schema, ns)) = self.walker.resolve(self.schema, self.ns.as_deref()) else {
            return self.value.serialize(serializer);
        };
        let ns = ns.as_deref();
        match (schema, self.value) {
            (Schema::Union(u), value) => match self.walker.pick(u.variants(), ns, value) {
                Some(variant) => self.child(variant, ns, value).serialize(serializer),
                None => value.serialize(serializer),
            },
            (Schema::Int | Schema::Date | Schema::TimeMillis, Value::Number(n)) => {
                match n.as_i64().map(i32::try_from) {
                    Some(Ok(v)) => serializer.serialize_i32(v),
                    Some(Err(_)) => Err(S::Error::custom(format!("{n} does not fit an int"))),
                    None => self.value.serialize(serializer),
                }
            }
            (
                Schema::Long
                | Schema::TimeMicros
                | Schema::TimestampMillis
                | Schema::TimestampMicros
                | Schema::TimestampNanos
                | Schema::LocalTimestampMillis
                | Schema::LocalTimestampMicros
                | Schema::LocalTimestampNanos,
                Value::Number(n),
            ) => match n.as_i64() {
                Some(v) => serializer.serialize_i64(v),
                None => self.value.serialize(serializer),
            },
            (Schema::Float, Value::Number(n)) => match n.as_f64() {
                Some(v) => serializer.serialize_f32(v as f32),
                None => self.value.serialize(serializer),
            },
            (Schema::Double, Value::Number(n)) => match n.as_f64() {
                Some(v) => serializer.serialize_f64(v),
                None => self.value.serialize(serializer),
            },
            (Schema::Array(a), Value::Array(items)) => {
                let mut seq = serializer.serialize_seq(Some(items.len()))?;
                for item in items {
                    seq.serialize_element(&self.child(&a.items, ns, item))?;
                }
                seq.end()
            }
            (Schema::Map(m), Value::Object(object)) => {
                let mut map = serializer.serialize_map(Some(object.len()))?;
                for (key, item) in object {
                    map.serialize_entry(key, &self.child(&m.types, ns, item))?;
                }
                map.end()
            }
            (Schema::Record(r), Value::Object(object)) => {
                let inner = namespace_of(&r.name.fully_qualified_name(ns).to_string());
                let mut map = serializer.serialize_map(Some(object.len()))?;
                for (key, item) in object {
                    match r.fields.iter().find(|f| &f.name == key) {
                        Some(field) => map.serialize_entry(
                            key,
                            &self.child(&field.schema, inner.as_deref(), item),
                        )?,
                        None => map.serialize_entry(key, item)?,
                    }
                }
                map.end()
            }
            _ => self.value.serialize(serializer),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use apache_avro::reader::datum::GenericDatumReader;
    use apache_avro::types::Value as A;

    fn schema(json: Value) -> AvroSchema {
        AvroSchema::parse(&json.to_string()).unwrap()
    }

    /// Encodes with the writer and decodes with apache-avro's reader.
    fn round_trip(schema_json: Value, value: Value) -> A {
        let schema = schema(schema_json);
        let data = schema.encode(&value, false).unwrap();
        let mut input = data.as_slice();
        let decoded = GenericDatumReader::builder(schema.root())
            .build()
            .unwrap()
            .read_value(&mut input)
            .unwrap();
        assert!(input.is_empty(), "trailing bytes after {decoded:?}");
        decoded
    }

    fn error(schema_json: Value, value: Value) -> String {
        schema(schema_json)
            .encode(&value, false)
            .unwrap_err()
            .to_string()
    }

    #[test]
    fn values_the_writer_accepts() {
        assert_eq!(round_trip(json!("null"), json!(null)), A::Null);
        assert_eq!(round_trip(json!("boolean"), json!(true)), A::Boolean(true));
        assert_eq!(round_trip(json!("double"), json!(1.5)), A::Double(1.5));
        assert_eq!(
            round_trip(json!("string"), json!("año")),
            A::String("año".into())
        );
        assert_eq!(
            round_trip(json!(["null", "string"]), json!("a@b.c")),
            A::Union(1, Box::new(A::String("a@b.c".into())))
        );
        assert_eq!(
            round_trip(json!(["null", "string"]), json!(null)),
            A::Union(0, Box::new(A::Null))
        );
        assert_eq!(
            round_trip(json!({"type": "array", "items": "string"}), json!(["a"])),
            A::Array(vec![A::String("a".into())])
        );
        assert_eq!(
            round_trip(
                json!({"type": "map", "values": "string"}),
                json!({"a": "b"})
            ),
            A::Map(HashMap::from([("a".to_owned(), A::String("b".into()))]))
        );
    }

    #[test]
    fn human_readable_does_not_change_json_values() {
        // `serde_json::Value` never asks the serializer whether it is human readable
        let schema = schema(json!({"type": "record", "name": "R", "fields": [
            {"name": "id", "type": {"type": "string", "logicalType": "uuid"}},
            {"name": "note", "type": ["null", "string"]}
        ]}));
        let value = json!({"id": "123e4567-e89b-12d3-a456-426614174000", "note": "hi"});
        assert_eq!(
            schema.encode(&value, true).unwrap(),
            schema.encode(&value, false).unwrap()
        );
    }

    #[test]
    fn writer_errors_are_reported() {
        assert!(error(json!("string"), json!(1)).starts_with("cannot encode the value: "));
        assert!(error(json!("int"), json!(4_000_000_000_u64)).contains("does not fit an int"));
    }

    #[test]
    fn integers_take_the_width_of_their_schema() {
        assert_eq!(round_trip(json!("int"), json!(1)), A::Int(1));
        assert_eq!(round_trip(json!("long"), json!(1)), A::Long(1));
        assert_eq!(round_trip(json!("float"), json!(1)), A::Float(1.0));
        assert_eq!(round_trip(json!("double"), json!(1)), A::Double(1.0));
        assert_eq!(
            round_trip(json!(["null", "long"]), json!(5)),
            A::Union(1, Box::new(A::Long(5)))
        );
        let record = json!({"type": "record", "name": "User", "fields": [
            {"name": "id", "type": "int"},
            {"name": "tags", "type": {"type": "array", "items": "long"}}
        ]});
        assert_eq!(
            round_trip(record, json!({"id": 1, "tags": [2]})),
            A::Record(vec![
                ("id".into(), A::Int(1)),
                ("tags".into(), A::Array(vec![A::Long(2)]))
            ])
        );
    }

    #[test]
    fn schemas_parsed_together_resolve_across_texts() {
        let root = json!({"type": "record", "name": "Order",
            "fields": [{"name": "money", "type": "Money"}]});
        let money = json!({"type": "record", "name": "Money",
            "fields": [{"name": "currency", "type": "string"}]});
        let schema = AvroSchema::parse_all(&[root.to_string(), money.to_string()]).unwrap();
        assert_eq!(
            schema
                .encode(&json!({"money": {"currency": "EUR"}}), false)
                .unwrap(),
            [6, b'E', b'U', b'R']
        );
    }

    fn user() -> Value {
        json!({
            "type": "record", "name": "User", "namespace": "shop",
            "fields": [
                {"name": "id", "type": "long"},
                {"name": "role", "type": "string", "default": "member"},
                {"name": "address", "type": ["null", {
                    "type": "record", "name": "Address",
                    "fields": [{"name": "zip", "type": "int"}]
                }]},
                {"name": "previous", "type": {"type": "array", "items": "Address"}, "default": []},
                {"name": "items", "type": {"type": "array", "items": {
                    "type": "record", "name": "Item",
                    "fields": [{"name": "price", "type": "double"}]
                }}, "default": []}
            ]
        })
    }

    #[test]
    fn skeleton_uses_defaults_zero_values_and_null() {
        let skeleton: Value = serde_json::from_str(&schema(user()).skeleton()).unwrap();
        assert_eq!(
            skeleton,
            json!({"id": 0, "role": "member", "address": null, "previous": [], "items": []})
        );
    }

    #[test]
    fn skeleton_of_a_recursive_type_ends() {
        let node = json!({"type": "record", "name": "Node",
            "fields": [{"name": "next", "type": "Node"}]});
        assert!(schema(node).skeleton().contains("null"));
    }
}
