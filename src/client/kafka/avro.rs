//! JSON to Avro binary, walking the schema next to the JSON so that errors name the field.

use std::collections::HashMap;

use apache_avro::Schema;
use apache_avro::schema::{InnerDecimalSchema, UnionSchema, UuidSchema};
use jiff::Timestamp;
use jiff::civil::{Date, DateTime};
use jiff::tz::TimeZone;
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

    /// Encodes `value` as bare Avro binary.
    pub fn encode(&self, value: &Value) -> Result<Vec<u8>, AvroError> {
        let names = self.names();
        let mut out = Vec::new();
        Walker { names: &names }.encode(self.root(), None, value, "value", &mut out)?;
        Ok(out)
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

    fn encode(
        &self,
        schema: &'a Schema,
        ns: Option<&str>,
        value: &Value,
        path: &str,
        out: &mut Vec<u8>,
    ) -> Result<(), AvroError> {
        let Some((schema, ns)) = self.resolve(schema, ns) else {
            return Err(AvroError(format!(
                "{path}: the schema references an unknown type"
            )));
        };
        let ns = ns.as_deref();
        let wrong = |expected: &str| {
            AvroError(format!(
                "{path}: expected {expected}, got {}",
                describe(value)
            ))
        };
        match schema {
            Schema::Null => {
                if !value.is_null() {
                    return Err(wrong("null"));
                }
            }
            Schema::Boolean => out.push(u8::from(value.as_bool().ok_or_else(|| wrong("boolean"))?)),
            Schema::Int | Schema::TimeMillis => long(out, int(value).ok_or_else(|| wrong("int"))?),
            Schema::Date => {
                let days = match value.as_str() {
                    Some(text) => {
                        let date: Date = text
                            .parse()
                            .map_err(|_| wrong("a date like \"2026-01-31\""))?;
                        i64::from(date.since(Date::constant(1970, 1, 1)).unwrap().get_days())
                    }
                    None => int(value).ok_or_else(|| wrong("a date"))?,
                };
                long(out, days);
            }
            Schema::Long | Schema::TimeMicros => {
                long(out, value.as_i64().ok_or_else(|| wrong("long"))?)
            }
            Schema::TimestampMillis | Schema::LocalTimestampMillis => {
                let n = timestamp(value, |t| Some(t.as_millisecond()))
                    .ok_or_else(|| wrong("milliseconds or an RFC 3339 timestamp"))?;
                long(out, n);
            }
            Schema::TimestampMicros | Schema::LocalTimestampMicros => {
                let n = timestamp(value, |t| Some(t.as_microsecond()))
                    .ok_or_else(|| wrong("microseconds or an RFC 3339 timestamp"))?;
                long(out, n);
            }
            Schema::TimestampNanos | Schema::LocalTimestampNanos => {
                let n = timestamp(value, |t| i64::try_from(t.as_nanosecond()).ok())
                    .ok_or_else(|| wrong("nanoseconds or an RFC 3339 timestamp"))?;
                long(out, n);
            }
            Schema::Float => {
                let n = value.as_f64().ok_or_else(|| wrong("float"))? as f32;
                if !n.is_finite() {
                    return Err(wrong("float"));
                }
                out.extend(n.to_le_bytes());
            }
            Schema::Double => {
                out.extend(value.as_f64().ok_or_else(|| wrong("double"))?.to_le_bytes())
            }
            Schema::String => bytes(
                out,
                value.as_str().ok_or_else(|| wrong("string"))?.as_bytes(),
            ),
            Schema::Bytes => bytes(
                out,
                &latin1(value).ok_or_else(|| wrong("bytes as a string"))?,
            ),
            Schema::Fixed(f) => {
                let data = latin1(value)
                    .filter(|b| b.len() == f.size)
                    .ok_or_else(|| wrong(&format!("a string of {} bytes", f.size)))?;
                out.extend(data);
            }
            Schema::Uuid(kind) => {
                let text = value.as_str().ok_or_else(|| wrong("a uuid string"))?;
                let raw = uuid(text).ok_or_else(|| wrong("a uuid string"))?;
                match kind {
                    UuidSchema::String => bytes(out, text.as_bytes()),
                    UuidSchema::Bytes => bytes(out, &raw),
                    UuidSchema::Fixed(_) => out.extend(raw),
                }
            }
            Schema::Decimal(d) => {
                let unscaled = decimal(value, d.scale).ok_or_else(|| {
                    wrong(&format!(
                        "a decimal with at most {} decimal places, such as \"12.34\"",
                        d.scale
                    ))
                })?;
                if unscaled.unsigned_abs().to_string().len() > d.precision.get() {
                    return Err(AvroError(format!(
                        "{path}: {} has more than {} digits",
                        describe(value),
                        d.precision
                    )));
                }
                match &d.inner {
                    InnerDecimalSchema::Bytes => bytes(out, &minimal_be(unscaled)),
                    InnerDecimalSchema::Fixed(f) => {
                        let raw = minimal_be(unscaled);
                        if raw.len() > f.size {
                            return Err(AvroError(format!(
                                "{path}: {} does not fit in {} bytes",
                                describe(value),
                                f.size
                            )));
                        }
                        let fill = if unscaled < 0 { 0xFF } else { 0 };
                        out.extend(std::iter::repeat_n(fill, f.size - raw.len()));
                        out.extend(raw);
                    }
                }
            }
            Schema::Duration(_) => {
                let part = |key: &str| {
                    u32::try_from(value.get(key)?.as_u64()?)
                        .ok()
                        .map(u32::to_le_bytes)
                };
                for key in ["months", "days", "millis"] {
                    out.extend(part(key).ok_or_else(|| {
                        wrong("a duration like {\"months\": 0, \"days\": 1, \"millis\": 0}")
                    })?);
                }
            }
            Schema::Enum(e) => {
                let symbol = value.as_str().ok_or_else(|| wrong("an enum symbol"))?;
                let index = e
                    .symbols
                    .iter()
                    .position(|s| s == symbol)
                    .ok_or_else(|| wrong(&format!("one of {}", e.symbols.join(", "))))?;
                long(out, index as i64);
            }
            Schema::Array(a) => {
                let items = value.as_array().ok_or_else(|| wrong("array"))?;
                if !items.is_empty() {
                    long(out, items.len() as i64);
                    for (i, item) in items.iter().enumerate() {
                        self.encode(&a.items, ns, item, &format!("{path}[{i}]"), out)?;
                    }
                }
                long(out, 0);
            }
            Schema::Map(m) => {
                let entries = value.as_object().ok_or_else(|| wrong("map"))?;
                if !entries.is_empty() {
                    long(out, entries.len() as i64);
                    for (key, item) in entries {
                        bytes(out, key.as_bytes());
                        self.encode(&m.types, ns, item, &format!("{path}.{key}"), out)?;
                    }
                }
                long(out, 0);
            }
            Schema::Record(record) => {
                let object = value.as_object().ok_or_else(|| wrong("record"))?;
                if let Some(unknown) = object
                    .keys()
                    .find(|k| !record.fields.iter().any(|f| &f.name == *k))
                {
                    return Err(AvroError(format!(
                        "{path}.{unknown}: the schema has no such field"
                    )));
                }
                for field in &record.fields {
                    let at = format!("{path}.{}", field.name);
                    let value = object
                        .get(&field.name)
                        .or(field.default.as_ref())
                        .ok_or_else(|| {
                            AvroError(format!("{at}: missing, and the schema has no default"))
                        })?;
                    self.encode(&field.schema, ns, value, &at, out)?;
                }
            }
            Schema::Union(union) => self.union(union, ns, value, path, out)?,
            Schema::BigDecimal => {
                return Err(AvroError(format!("{path}: big-decimal is not supported")));
            }
            Schema::Ref { .. } => {
                return Err(AvroError(format!(
                    "{path}: the schema references an unknown type"
                )));
            }
        }
        Ok(())
    }

    /// The tagged form `{"string": "a"}` picks its branch; a plain value takes the first
    /// branch that fits.
    fn union(
        &self,
        union: &'a UnionSchema,
        ns: Option<&str>,
        value: &Value,
        path: &str,
        out: &mut Vec<u8>,
    ) -> Result<(), AvroError> {
        let variants = union.variants();
        let mut tagged_error = None;
        if let Some((tag, inner)) = single_entry(value)
            && let Some(index) = variants.iter().position(|v| self.is_named(v, ns, tag))
        {
            let mut attempt = Vec::new();
            long(&mut attempt, index as i64);
            match self.encode(&variants[index], ns, inner, path, &mut attempt) {
                Ok(()) => {
                    out.extend(attempt);
                    return Ok(());
                }
                Err(e) => tagged_error = Some(e),
            }
        }
        let mut errors = Vec::new();
        for (index, variant) in variants.iter().enumerate() {
            let mut attempt = Vec::new();
            long(&mut attempt, index as i64);
            match self.encode(variant, ns, value, path, &mut attempt) {
                Ok(()) => {
                    out.extend(attempt);
                    return Ok(());
                }
                Err(e) => errors.push((variant, e)),
            }
        }
        if let Some(error) = tagged_error {
            return Err(error);
        }
        // With one branch besides null, its own error says more than "no branch fits".
        let mut real = errors.iter().filter(|(v, _)| !matches!(v, Schema::Null));
        if let (Some((_, error)), None) = (real.next(), real.next()) {
            return Err(error.clone());
        }
        let names: Vec<String> = variants.iter().map(|v| self.type_name(v, ns)).collect();
        Err(AvroError(format!(
            "{path}: expected one of {}, got {}",
            names.join(", "),
            describe(value)
        )))
    }

    fn type_name(&self, schema: &'a Schema, ns: Option<&str>) -> String {
        let Some((schema, ns)) = self.resolve(schema, ns) else {
            return "unknown".into();
        };
        let ns = ns.as_deref();
        match schema {
            Schema::Record(r) => r.name.fully_qualified_name(ns).to_string(),
            Schema::Enum(e) => e.name.fully_qualified_name(ns).to_string(),
            Schema::Fixed(f) => f.name.fully_qualified_name(ns).to_string(),
            Schema::Null => "null".into(),
            Schema::Boolean => "boolean".into(),
            Schema::Int | Schema::Date | Schema::TimeMillis => "int".into(),
            Schema::Long
            | Schema::TimeMicros
            | Schema::TimestampMillis
            | Schema::TimestampMicros
            | Schema::TimestampNanos
            | Schema::LocalTimestampMillis
            | Schema::LocalTimestampMicros
            | Schema::LocalTimestampNanos => "long".into(),
            Schema::Float => "float".into(),
            Schema::Double => "double".into(),
            Schema::Bytes => "bytes".into(),
            Schema::String | Schema::Uuid(UuidSchema::String) => "string".into(),
            Schema::Array(_) => "array".into(),
            Schema::Map(_) => "map".into(),
            Schema::Decimal(_) => "bytes".into(),
            _ => "unknown".into(),
        }
    }

    fn is_named(&self, schema: &'a Schema, ns: Option<&str>, tag: &str) -> bool {
        let name = self.type_name(schema, ns);
        name == tag || name.rsplit('.').next() == Some(tag)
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

fn single_entry(value: &Value) -> Option<(&str, &Value)> {
    let object = value.as_object()?;
    match object.len() {
        1 => object.iter().next().map(|(k, v)| (k.as_str(), v)),
        _ => None,
    }
}

fn describe(value: &Value) -> String {
    let kind = match value {
        Value::Null => return "null".into(),
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    };
    let text: String = value.to_string().chars().take(60).collect();
    format!("{kind} {text}")
}

fn int(value: &Value) -> Option<i64> {
    Some(i64::from(i32::try_from(value.as_i64()?).ok()?))
}

fn timestamp(value: &Value, unit: impl Fn(&Timestamp) -> Option<i64>) -> Option<i64> {
    match value {
        Value::Number(n) => n.as_i64(),
        Value::String(text) => {
            let parsed = text.parse::<Timestamp>().ok().or_else(|| {
                // local timestamps have no offset
                let naive: DateTime = text.parse().ok()?;
                naive.to_zoned(TimeZone::UTC).ok().map(|z| z.timestamp())
            })?;
            unit(&parsed)
        }
        _ => None,
    }
}

/// Avro's JSON encoding writes bytes as a string of code points 0 to 255.
fn latin1(value: &Value) -> Option<Vec<u8>> {
    value
        .as_str()?
        .chars()
        .map(|c| u8::try_from(u32::from(c)).ok())
        .collect()
}

fn uuid(text: &str) -> Option<[u8; 16]> {
    let groups: Vec<&str> = text.split('-').collect();
    if groups.iter().map(|g| g.len()).collect::<Vec<_>>() != [8, 4, 4, 4, 12] {
        return None;
    }
    let hex = groups.concat();
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u128::from_str_radix(&hex, 16).ok().map(u128::to_be_bytes)
}

/// The unscaled value of a decimal written as `"12.34"` (or a JSON number).
fn decimal(value: &Value, scale: usize) -> Option<i128> {
    let text = match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.as_str()),
    };
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    let all_digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty() || fraction.len() > scale || !all_digits(whole) || !all_digits(fraction) {
        return None;
    }
    let unscaled: i128 = format!("{whole}{fraction}{}", "0".repeat(scale - fraction.len()))
        .parse()
        .ok()?;
    Some(if negative { -unscaled } else { unscaled })
}

/// Big-endian two's complement, in as few bytes as hold the value.
fn minimal_be(n: i128) -> Vec<u8> {
    let raw = n.to_be_bytes();
    let mut start = 0;
    while start < 15
        && ((raw[start] == 0 && raw[start + 1] < 0x80)
            || (raw[start] == 0xFF && raw[start + 1] >= 0x80))
    {
        start += 1;
    }
    raw[start..].to_vec()
}

fn long(out: &mut Vec<u8>, n: i64) {
    let mut z = ((n << 1) ^ (n >> 63)) as u64;
    while z >= 0x80 {
        out.push((z as u8) | 0x80);
        z >>= 7;
    }
    out.push(z as u8);
}

fn bytes(out: &mut Vec<u8>, data: &[u8]) {
    long(out, data.len() as i64);
    out.extend(data);
}

#[cfg(test)]
mod tests {
    use super::*;
    use apache_avro::reader::datum::GenericDatumReader;
    use apache_avro::types::Value as A;

    fn schema(json: Value) -> AvroSchema {
        AvroSchema::parse(&json.to_string()).unwrap()
    }

    /// Encodes with hozd and decodes with apache-avro, the reference.
    fn round_trip(schema_json: Value, value: Value) -> A {
        let schema = schema(schema_json);
        let data = schema.encode(&value).unwrap();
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
        schema(schema_json).encode(&value).unwrap_err().to_string()
    }

    #[test]
    fn primitives() {
        assert_eq!(round_trip(json!("null"), json!(null)), A::Null);
        assert_eq!(round_trip(json!("boolean"), json!(true)), A::Boolean(true));
        assert_eq!(round_trip(json!("int"), json!(-300)), A::Int(-300));
        assert_eq!(
            round_trip(json!("long"), json!(i64::MIN)),
            A::Long(i64::MIN)
        );
        assert_eq!(round_trip(json!("float"), json!(1.5)), A::Float(1.5));
        assert_eq!(round_trip(json!("double"), json!(2)), A::Double(2.0));
        assert_eq!(
            round_trip(json!("string"), json!("año")),
            A::String("año".into())
        );
        assert_eq!(
            round_trip(json!("bytes"), json!("\u{0}\u{ff}")),
            A::Bytes(vec![0, 255])
        );
    }

    #[test]
    fn complex_types() {
        let fixed = json!({"type": "fixed", "name": "F", "size": 2});
        assert_eq!(round_trip(fixed, json!("ab")), A::Fixed(2, b"ab".to_vec()));
        let symbols = json!({"type": "enum", "name": "E", "symbols": ["A", "B"]});
        assert_eq!(round_trip(symbols, json!("B")), A::Enum(1, "B".into()));
        assert_eq!(
            round_trip(json!({"type": "array", "items": "int"}), json!([1, 2])),
            A::Array(vec![A::Int(1), A::Int(2)])
        );
        assert_eq!(
            round_trip(json!({"type": "map", "values": "int"}), json!({"a": 1})),
            A::Map(HashMap::from([("a".to_owned(), A::Int(1))]))
        );
    }

    #[test]
    fn both_union_spellings() {
        let s = json!(["null", "string"]);
        let expected = A::Union(1, Box::new(A::String("a@b.c".into())));
        assert_eq!(round_trip(s.clone(), json!("a@b.c")), expected);
        assert_eq!(round_trip(s.clone(), json!({"string": "a@b.c"})), expected);
        assert_eq!(round_trip(s, json!(null)), A::Union(0, Box::new(A::Null)));
    }

    #[test]
    fn a_tag_picks_between_branches_of_the_same_json_type() {
        let s = json!(["int", "long"]);
        assert_eq!(
            round_trip(s.clone(), json!(1)),
            A::Union(0, Box::new(A::Int(1)))
        );
        assert_eq!(
            round_trip(s, json!({"long": 1})),
            A::Union(1, Box::new(A::Long(1)))
        );
    }

    #[test]
    fn logical_types() {
        let ts = json!({"type": "long", "logicalType": "timestamp-millis"});
        assert_eq!(
            round_trip(ts.clone(), json!(1500)),
            A::TimestampMillis(1500)
        );
        assert_eq!(
            round_trip(ts, json!("1970-01-01T01:00:01.5+01:00")),
            A::TimestampMillis(1500)
        );
        let date = json!({"type": "int", "logicalType": "date"});
        assert_eq!(round_trip(date, json!("1970-01-11")), A::Date(10));
        let dec = json!({"type": "bytes", "logicalType": "decimal", "precision": 6, "scale": 2});
        for (text, unscaled) in [("12.34", vec![0x04, 0xD2]), ("-1", vec![0x9C])] {
            let A::Decimal(d) = round_trip(dec.clone(), json!(text)) else {
                panic!("expected a decimal");
            };
            assert_eq!(Vec::<u8>::try_from(d).unwrap(), unscaled);
        }
        let id = "123e4567-e89b-12d3-a456-426614174000";
        let uuid = json!({"type": "string", "logicalType": "uuid"});
        assert_eq!(
            schema(uuid.clone()).encode(&json!(id)).unwrap()[1..],
            *id.as_bytes()
        );
        assert!(error(uuid, json!("nope")).contains("uuid"));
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
    fn errors_name_the_field() {
        let value = json!({"id": 1, "address": {"zip": "28001"}});
        assert_eq!(
            error(user(), value),
            "value.address.zip: expected int, got string \"28001\""
        );
        let value = json!({"id": 1, "address": null, "items": [{"price": 1}, {"price": "x"}]});
        assert_eq!(
            error(user(), value),
            "value.items[1].price: expected double, got string \"x\""
        );
        assert_eq!(
            error(user(), json!({"address": null})),
            "value.id: missing, and the schema has no default"
        );
        assert_eq!(
            error(user(), json!({"id": 1, "address": null, "nmae": 1})),
            "value.nmae: the schema has no such field"
        );
    }

    #[test]
    fn defaults_and_named_references() {
        let value =
            json!({"id": 1, "address": {"shop.Address": {"zip": 1}}, "previous": [{"zip": 2}]});
        let A::Record(fields) = round_trip(user(), value) else {
            panic!("expected a record");
        };
        assert_eq!(fields[1], ("role".into(), A::String("member".into())));
        assert_eq!(
            fields[3],
            (
                "previous".into(),
                A::Array(vec![A::Record(vec![("zip".into(), A::Int(2))])])
            )
        );
    }

    #[test]
    fn schemas_parsed_together_resolve_across_texts() {
        let root = json!({"type": "record", "name": "Order",
            "fields": [{"name": "money", "type": "Money"}]});
        let money = json!({"type": "record", "name": "Money",
            "fields": [{"name": "cents", "type": "int"}]});
        let schema = AvroSchema::parse_all(&[root.to_string(), money.to_string()]).unwrap();
        assert_eq!(schema.encode(&json!({"money": {"cents": 1}})).unwrap(), [2]);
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
