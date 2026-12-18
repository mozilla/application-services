// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The `targeting:` section of a manifest: the single declaration of an app's
//! recorded Nimbus targeting context.

use std::collections::{BTreeMap, HashMap};

use heck::ToLowerCamelCase;
use serde::{Deserialize, Serialize};

use crate::error::{FMLError, Result};
use crate::intermediate_representation::{EnumDef, TypeRef};
use crate::parser::get_typeref_from_string;

pub(crate) mod event_query;
pub(crate) mod kotlin;
pub(crate) mod metric;

const BUILTINS: &str = include_str!("builtins.yaml");

#[derive(Debug, Deserialize, Serialize, Clone, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub(crate) struct TargetingBlock {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) metric: Option<TargetingMetric>,
    #[serde(
        default,
        deserialize_with = "unique_keys",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub(crate) event_queries: BTreeMap<String, String>,
    #[serde(
        default,
        deserialize_with = "unique_keys",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub(crate) attributes: BTreeMap<String, TargetingAttributeBody>,
}

fn unique_keys<'de, D, V>(deserializer: D) -> std::result::Result<BTreeMap<String, V>, D::Error>
where
    D: serde::Deserializer<'de>,
    V: Deserialize<'de>,
{
    struct Unique<V>(std::marker::PhantomData<V>);

    impl<'de, V: Deserialize<'de>> serde::de::Visitor<'de> for Unique<V> {
        type Value = BTreeMap<String, V>;

        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a map")
        }

        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut access: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            let mut map = BTreeMap::new();
            while let Some((key, value)) = access.next_entry::<String, V>()? {
                if map.insert(key.clone(), value).is_some() {
                    return Err(serde::de::Error::custom(format!("duplicate key `{key}`")));
                }
            }
            Ok(map)
        }
    }

    deserializer.deserialize_map(Unique(std::marker::PhantomData))
}

#[derive(Debug, Deserialize, Serialize, Clone, PartialEq, Eq)]
pub(crate) struct TargetingMetric {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) path: Option<String>,
    pub(crate) category: String,
    pub(crate) name: String,
    /// Standard Glean metric metadata, passed through to the generated metric.
    #[serde(flatten)]
    pub(crate) metadata: serde_yaml::Mapping,
}

#[derive(Debug, Deserialize, Serialize, Clone, Copy, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum AttributeSource {
    #[default]
    App,
    Sdk,
}

impl AttributeSource {
    fn is_app(&self) -> bool {
        *self == Self::App
    }
}

#[derive(Debug, Deserialize, Serialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct TargetingAttributeBody {
    #[serde(rename = "type")]
    pub(crate) variable_type: String,
    pub(crate) description: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) deprecated: bool,
    #[serde(default, skip_serializing_if = "AttributeSource::is_app")]
    pub(crate) source: AttributeSource,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct TargetingDef {
    pub(crate) metric: Option<TargetingMetric>,
    pub(crate) event_queries: BTreeMap<String, String>,
    pub(crate) attributes: BTreeMap<String, TargetingAttribute>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TargetingAttribute {
    pub(crate) typ: TypeRef,
    pub(crate) doc: String,
    pub(crate) deprecated: bool,
    pub(crate) source: AttributeSource,
}

impl TargetingBlock {
    pub(crate) fn into_def(self, types: &HashMap<String, TypeRef>) -> Result<TargetingDef> {
        let mut attributes = BTreeMap::new();
        for (key, body) in self.attributes {
            let path = format!("targeting/attributes/{key}");
            if body.variable_type.matches('<').count() > 1 {
                return Err(FMLError::ValidationError(
                    path,
                    format!(
                        "nested types like `{}` are not supported",
                        body.variable_type
                    ),
                ));
            }
            let typ = get_typeref_from_string(body.variable_type, types)
                .map_err(|e| FMLError::ValidationError(path, e.to_string()))?;
            attributes.insert(
                key,
                TargetingAttribute {
                    typ,
                    doc: body.description,
                    deprecated: body.deprecated,
                    source: body.source,
                },
            );
        }
        Ok(TargetingDef {
            metric: self.metric,
            event_queries: self.event_queries,
            attributes,
        })
    }
}

impl From<TargetingDef> for TargetingBlock {
    fn from(def: TargetingDef) -> Self {
        let attributes = def
            .attributes
            .into_iter()
            .map(|(key, attr)| {
                (
                    key,
                    TargetingAttributeBody {
                        variable_type: attr.typ.to_string(),
                        description: attr.doc,
                        deprecated: attr.deprecated,
                        source: attr.source,
                    },
                )
            })
            .collect();
        Self {
            metric: def.metric.map(|m| TargetingMetric { path: None, ..m }),
            event_queries: def.event_queries,
            attributes,
        }
    }
}

impl TargetingBlock {
    /// Adds the SDK's own attributes for the keys that the app hasn't declared itself.
    pub(crate) fn with_builtins(mut self) -> Self {
        let builtins: BTreeMap<String, TargetingAttributeBody> =
            serde_yaml::from_str(BUILTINS).expect("bundled targeting built-ins are valid");
        for (key, body) in builtins {
            self.attributes
                .entry(key)
                .or_insert(TargetingAttributeBody {
                    source: AttributeSource::Sdk,
                    ..body
                });
        }
        self
    }
}

impl TargetingDef {
    pub(crate) fn recorded_attributes(
        &self,
    ) -> impl Iterator<Item = (&String, &TargetingAttribute)> {
        self.attributes
            .iter()
            .filter(|(_, a)| a.source == AttributeSource::App && !a.deprecated)
    }

    pub(crate) fn metric(&self) -> Result<&TargetingMetric> {
        self.metric.as_ref().ok_or_else(|| {
            FMLError::ValidationError(
                "targeting".into(),
                "the `targeting` section has no `metric` block".into(),
            )
        })
    }

    pub(crate) fn validate(&self, enums: &BTreeMap<String, EnumDef>) -> Result<()> {
        let invalid = |path: String, msg: String| Err(FMLError::ValidationError(path, msg));

        for (key, attr) in &self.attributes {
            let path = format!("targeting/attributes/{key}");
            if !is_identifier(key) {
                return invalid(path, format!("`{key}` is not a valid attribute key"));
            }
            if RESERVED_KEYS.contains(&key.as_str()) {
                return invalid(path, format!("`{key}` is reserved"));
            }
            if let Some(reason) = unsupported(&attr.typ, enums, true) {
                return invalid(path, reason);
            }
        }

        let mut by_camel: BTreeMap<String, &str> = BTreeMap::new();
        for key in self.recorded_attributes().map(|(k, _)| k.as_str()) {
            if let Some(other) = by_camel.insert(key.to_lower_camel_case(), key) {
                return invalid(
                    format!("targeting/attributes/{key}"),
                    format!(
                        "`{key}` and `{other}` become the same property in the generated code and Glean metric"
                    ),
                );
            }
        }

        for (name, query) in &self.event_queries {
            let path = format!("targeting/event-queries/{name}");
            if !is_identifier(name) {
                return invalid(path, format!("`{name}` is not a valid event query name"));
            }
            if let Err(reason) = event_query::validate(query) {
                return invalid(path, reason);
            }
        }
        Ok(())
    }
}

/// Keys the generated context uses for itself.
const RESERVED_KEYS: &[&str] = &["events", "event_query_values"];

fn is_identifier(s: &str) -> bool {
    let mut chars = s.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn unsupported(typ: &TypeRef, enums: &BTreeMap<String, EnumDef>, outer: bool) -> Option<String> {
    match typ {
        TypeRef::Boolean | TypeRef::Int | TypeRef::String => None,
        TypeRef::Enum(name) if enums.contains_key(name) => None,
        TypeRef::Option(inner) if outer => unsupported(inner, enums, false),
        TypeRef::List(inner) if outer => unsupported(inner, enums, false),
        TypeRef::List(inner) => match **inner {
            TypeRef::Option(_) | TypeRef::List(_) => Some(format!("{typ} is not supported")),
            _ => unsupported(inner, enums, false),
        },
        other => Some(format!(
            "`{other}` can't be used as a targeting attribute type: use Boolean, Int, String, an enum, or an Option or List of those"
        )),
    }
}

#[cfg(test)]
mod test {
    use super::*;

    fn block(yaml: &str) -> TargetingBlock {
        serde_yaml::from_str(yaml).unwrap()
    }

    fn def(yaml: &str) -> Result<TargetingDef> {
        block(yaml).into_def(&HashMap::new())
    }

    #[test]
    fn test_parses_metric_with_passthrough_metadata() {
        let b = block(
            r#"
            metric:
              path: a/metrics.yaml
              category: nimbus_system
              name: recorded_nimbus_context
              expires: never
              data-sensitivity: [interaction]
            "#,
        );
        let metric = b.metric.unwrap();
        assert_eq!(metric.path.as_deref(), Some("a/metrics.yaml"));
        assert_eq!(metric.metadata.len(), 2);
        assert!(metric.metadata.contains_key("data-sensitivity"));
    }

    #[test]
    fn test_unknown_attribute_field_is_rejected() {
        let r: std::result::Result<TargetingBlock, _> = serde_yaml::from_str(
            "attributes: { a: { type: Boolean, description: d, defualt: true } }",
        );
        assert!(r.is_err());
    }

    #[test]
    fn test_duplicate_keys_are_rejected() {
        let r: std::result::Result<TargetingBlock, _> = serde_yaml::from_str(
            r#"
            attributes:
              a: { type: Boolean, description: one }
              a: { type: Boolean, description: two }
            "#,
        );
        assert!(r.is_err());
    }

    #[test]
    fn test_types_are_resolved() -> Result<()> {
        let d = def(r#"
            attributes:
              a: { type: "Option<Int>", description: d }
              b: { type: "List<String>", description: d }
            "#)?;
        assert_eq!(
            d.attributes["a"].typ,
            TypeRef::Option(Box::new(TypeRef::Int))
        );
        assert_eq!(
            d.attributes["b"].typ,
            TypeRef::List(Box::new(TypeRef::String))
        );
        Ok(())
    }

    #[test]
    fn test_validation_rejects_unsupported_types() -> Result<()> {
        let d = def(r#"
            attributes:
              a: { type: "Map<String, Int>", description: d }
            "#)?;
        assert!(d.validate(&Default::default()).is_err());
        Ok(())
    }

    #[test]
    fn test_nested_types_are_an_error_not_a_panic() {
        for nested in [
            "Option<Option<Int>>",
            "Option<List<String>>",
            "List<Option<Int>>",
        ] {
            let err = def(&format!(
                "attributes: {{ a: {{ type: \"{nested}\", description: d }} }}"
            ))
            .unwrap_err()
            .to_string();
            assert!(err.contains("nested types"), "{err}");
        }
    }

    #[test]
    fn test_validation_rejects_bad_and_reserved_keys() -> Result<()> {
        for key in ["has-dash", "events", "1st"] {
            let d = def(&format!(
                "attributes: {{ '{key}': {{ type: Boolean, description: d }} }}"
            ))?;
            assert!(d.validate(&Default::default()).is_err(), "{key}");
        }
        Ok(())
    }

    #[test]
    fn test_validation_rejects_keys_that_collide_once_camel_cased() -> Result<()> {
        let d = def(
            "attributes: { is_first_run: { type: Boolean, description: d }, isFirstRun: { type: String, description: d } }",
        )?;
        let err = d.validate(&Default::default()).unwrap_err().to_string();
        assert!(err.contains("become the same property"), "{err}");

        let d = def(
            "attributes: { is_first_run: { type: Boolean, description: d }, isFirstRun: { type: String, description: d, deprecated: true } }",
        )?;
        assert!(d.validate(&Default::default()).is_ok());
        Ok(())
    }

    #[test]
    fn test_validation_checks_enums_exist() -> Result<()> {
        let mut types = HashMap::new();
        types.insert("Known".to_string(), TypeRef::Enum("Known".into()));
        let d = block("attributes: { a: { type: Known, description: d } }").into_def(&types)?;
        assert!(d.validate(&Default::default()).is_err());

        let enums = EnumDef::into_map(&[EnumDef::new("Known", &["x"])]);
        assert!(d.validate(&enums).is_ok());
        Ok(())
    }

    #[test]
    fn test_builtins_do_not_override_app_declarations() {
        let b = block(
            "attributes: { locale: { type: Boolean, description: mine }, is_first_run: { type: Boolean, description: d } }",
        )
        .with_builtins();
        assert_eq!(b.attributes["locale"].description, "mine");
        assert_eq!(b.attributes["locale"].source, AttributeSource::App);
        assert_eq!(b.attributes["os_version"].source, AttributeSource::Sdk);
        assert_eq!(b.attributes["is_first_run"].source, AttributeSource::App);
    }

    #[test]
    fn test_builtins_are_all_valid() -> Result<()> {
        let d = TargetingBlock::default()
            .with_builtins()
            .into_def(&HashMap::new())?;
        d.validate(&Default::default())?;
        assert_eq!(d.recorded_attributes().count(), 0);
        Ok(())
    }
}
