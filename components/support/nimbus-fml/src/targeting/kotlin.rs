// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Generates the app's Kotlin `RecordedContext` implementation.

use std::collections::BTreeMap;
use std::fmt::Write;

use heck::{ToLowerCamelCase, ToShoutySnakeCase, ToUpperCamelCase};

use super::{TargetingAttribute, TargetingDef, TargetingMetric};
use crate::error::Result;
use crate::intermediate_representation::{EnumDef, TypeRef};

pub(crate) fn imports(glean_package: &str, def: &TargetingDef) -> Result<Vec<String>> {
    let metric = def.metric()?;
    Ok(vec![
        "org.json.JSONArray".to_string(),
        "org.mozilla.experiments.nimbus.internal.JsonObject".to_string(),
        "org.mozilla.experiments.nimbus.internal.RecordedContext".to_string(),
        format!(
            "{glean_package}.GleanMetrics.{}",
            metric.category.to_upper_camel_case()
        ),
    ])
}

pub(crate) fn render(def: &TargetingDef, enums: &BTreeMap<String, EnumDef>) -> Result<String> {
    let metric = def.metric()?;
    let mut out = String::new();
    write_class(&mut out, def, metric, enums).map_err(anyhow::Error::from)?;
    Ok(out)
}

fn write_class(
    out: &mut String,
    def: &TargetingDef,
    metric: &TargetingMetric,
    enums: &BTreeMap<String, EnumDef>,
) -> std::fmt::Result {
    let class = metric.name.to_upper_camel_case();
    let glean = metric.category.to_upper_camel_case();
    let glean_object = format!("{glean}.{class}Object");

    let attributes: Vec<(&String, &TargetingAttribute)> = def.recorded_attributes().collect();
    let queries: Vec<(&String, &String)> = def.event_queries.iter().collect();

    out.push_str("\n/** Keys of the event queries declared in the `targeting` section. */\n");
    for (name, _) in &queries {
        writeln!(
            out,
            "const val {} = {}",
            name.to_shouty_snake_case(),
            quoted(name)
        )?;
    }

    writeln!(out, "\nprivate val EVENT_QUERIES: Map<String, String> =")?;
    if queries.is_empty() {
        writeln!(out, "    mapOf()")?;
    } else {
        writeln!(out, "    mapOf(")?;
        for (name, query) in &queries {
            writeln!(
                out,
                "        {} to {},",
                name.to_shouty_snake_case(),
                quoted(query)
            )?;
        }
        writeln!(out, "    )")?;
    }

    writeln!(
        out,
        "\n/**\n * The targeting context recorded to Glean as `{}.{}`.\n *\n * This is generated from the `targeting` section of the feature manifest.\n */",
        metric.category, metric.name
    )?;
    writeln!(out, "@Suppress(\"LongParameterList\")")?;
    writeln!(out, "class {class}(")?;
    for (key, attr) in &attributes {
        if !attr.doc.is_empty() {
            writeln!(out, "    /** {} */", attr.doc.trim())?;
        }
        writeln!(
            out,
            "    val {}: {},",
            key.to_lower_camel_case(),
            kt_type(&attr.typ)
        )?;
    }
    writeln!(out, ") : RecordedContext {{")?;
    writeln!(
        out,
        "    private var eventQueryValues: Map<String, Double> = mapOf()\n"
    )?;
    writeln!(
        out,
        "    override fun getEventQueries(): Map<String, String> = EVENT_QUERIES\n"
    )?;
    writeln!(
        out,
        "    override fun setEventQueryValues(eventQueryValues: Map<String, Double>) {{\n        this.eventQueryValues = eventQueryValues\n    }}\n"
    )?;

    writeln!(out, "    override fun toJson(): JsonObject =")?;
    writeln!(out, "        JsonObject(")?;
    writeln!(out, "            mapOf(")?;
    writeln!(
        out,
        "                \"events\" to JsonObject(eventQueryValues),"
    )?;
    for (key, attr) in &attributes {
        writeln!(
            out,
            "                {} to {},",
            quoted(key),
            json(&attr.typ, &key.to_lower_camel_case())
        )?;
    }
    writeln!(out, "            ),")?;
    writeln!(out, "        )\n")?;

    writeln!(out, "    override fun record() {{")?;
    writeln!(
        out,
        "        {glean}.{}.set(",
        metric.name.to_lower_camel_case()
    )?;
    writeln!(out, "            {glean_object}(")?;
    if !queries.is_empty() {
        writeln!(
            out,
            "                eventQueryValues = {glean_object}ItemEventQueryValuesObject("
        )?;
        for (name, _) in &queries {
            writeln!(
                out,
                "                    {} = eventQueryValues[{}]?.toInt(),",
                name.to_lower_camel_case(),
                name.to_shouty_snake_case()
            )?;
        }
        writeln!(out, "                ),")?;
    }
    for (key, attr) in &attributes {
        let var = key.to_lower_camel_case();
        writeln!(
            out,
            "                {var} = {},",
            glean_value(
                &attr.typ,
                &var,
                &format!("{glean_object}{}", var.to_upper_camel_case())
            )
        )?;
    }
    writeln!(out, "            ),")?;
    writeln!(out, "        )")?;
    writeln!(out, "    }}\n")?;

    writeln!(out, "    companion object {{")?;
    writeln!(
        out,
        "        /** Creates an instance for tests, with a default for every attribute. */"
    )?;
    writeln!(out, "        internal fun createForTest(")?;
    for (key, attr) in &attributes {
        let ty = kt_type(&attr.typ);
        match test_default(&attr.typ, enums) {
            Some(default) => writeln!(
                out,
                "            {}: {ty} = {default},",
                key.to_lower_camel_case()
            )?,
            None => writeln!(out, "            {}: {ty},", key.to_lower_camel_case())?,
        }
    }
    writeln!(out, "        ): {class} =")?;
    writeln!(out, "            {class}(")?;
    for (key, _) in &attributes {
        let var = key.to_lower_camel_case();
        writeln!(out, "                {var} = {var},")?;
    }
    writeln!(out, "            )")?;
    writeln!(out, "    }}")?;
    writeln!(out, "}}")
}

fn quoted(s: &str) -> String {
    let escaped = s
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('$', "\\$");
    format!("\"{escaped}\"")
}

fn kt_type(typ: &TypeRef) -> String {
    match typ {
        TypeRef::Boolean => "Boolean".into(),
        TypeRef::Int => "Int".into(),
        TypeRef::Option(inner) => format!("{}?", kt_type(inner)),
        TypeRef::List(inner) => format!("List<{}>", kt_type(inner)),
        TypeRef::Enum(name) => name.to_upper_camel_case(),
        _ => "String".into(),
    }
}

fn is_passthrough(typ: &TypeRef) -> bool {
    matches!(typ, TypeRef::Boolean | TypeRef::Int | TypeRef::String)
}

fn json(typ: &TypeRef, expr: &str) -> String {
    match typ {
        t if is_passthrough(t) => expr.to_string(),
        TypeRef::Enum(_) => format!("{expr}.toJSONString()"),
        TypeRef::Option(inner) if is_passthrough(inner) => expr.to_string(),
        TypeRef::Option(inner) => format!("{expr}?.let {{ {} }}", json(inner, "it")),
        TypeRef::List(inner) if is_passthrough(inner) => format!("JSONArray({expr})"),
        TypeRef::List(inner) => format!("JSONArray({expr}.map {{ {} }})", json(inner, "it")),
        _ => expr.to_string(),
    }
}

fn glean_value(typ: &TypeRef, expr: &str, list_wrapper: &str) -> String {
    match typ {
        t if is_passthrough(t) => expr.to_string(),
        TypeRef::Enum(_) => format!("{expr}.toJSONString()"),
        TypeRef::Option(inner) if is_passthrough(inner) => expr.to_string(),
        TypeRef::Option(inner) => format!(
            "{expr}?.let {{ {} }}",
            glean_value(inner, "it", list_wrapper)
        ),
        TypeRef::List(inner) if is_passthrough(inner) => {
            format!("{list_wrapper}({expr}.toMutableList())")
        }
        TypeRef::List(inner) => format!(
            "{list_wrapper}({expr}.map {{ {} }}.toMutableList())",
            json(inner, "it")
        ),
        _ => expr.to_string(),
    }
}

fn test_default(typ: &TypeRef, enums: &BTreeMap<String, EnumDef>) -> Option<String> {
    match typ {
        TypeRef::Boolean => Some("false".into()),
        TypeRef::Int => Some("0".into()),
        TypeRef::String => Some("\"\"".into()),
        TypeRef::Option(_) => Some("null".into()),
        TypeRef::List(_) => Some("emptyList()".into()),
        TypeRef::Enum(name) => {
            let variant = enums.get(name)?.variants.first()?;
            Some(format!(
                "{}.{}",
                name.to_upper_camel_case(),
                variant.name.to_shouty_snake_case()
            ))
        }
        _ => None,
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::targeting::TargetingBlock;
    use std::collections::HashMap;

    fn def(yaml: &str) -> TargetingDef {
        let mut types = HashMap::new();
        types.insert("Mode".to_string(), TypeRef::Enum("Mode".into()));
        let block: TargetingBlock = serde_yaml::from_str(yaml).unwrap();
        block.into_def(&types).unwrap()
    }

    fn enums() -> BTreeMap<String, EnumDef> {
        EnumDef::into_map(&[EnumDef::new("Mode", &["dark-mode", "light"])])
    }

    const SAMPLE: &str = r#"
        metric: { category: nimbus_system, name: recorded_nimbus_context }
        event-queries:
          days_opened_in_last_28: "'app_opened'|eventCountNonZero('Days', 28, 0)"
        attributes:
          is_first_run: { type: Boolean, description: True on the first launch. }
          days_since_install: { type: "Option<Int>", description: d }
          addon_ids: { type: "List<String>", description: d }
          install_referrer_response_utm_source: { type: String, description: d }
          mode: { type: Mode, description: d }
          modes: { type: "List<Mode>", description: d }
    "#;

    #[test]
    fn test_class_shape() {
        let kt = render(&def(SAMPLE), &enums()).unwrap();
        assert!(kt.contains("class RecordedNimbusContext("));
        assert!(kt.contains(") : RecordedContext {"));
        assert!(kt.contains("val isFirstRun: Boolean,"));
        assert!(kt.contains("val daysSinceInstall: Int?,"));
        assert!(kt.contains("val addonIds: List<String>,"));
        assert!(kt.contains("val installReferrerResponseUtmSource: String,"));
        assert!(kt.contains("val mode: Mode,"));
        assert!(kt.contains("val modes: List<Mode>,"));
        assert!(kt.contains("const val DAYS_OPENED_IN_LAST_28 = \"days_opened_in_last_28\""));
    }

    #[test]
    fn test_to_json_keys_are_the_declared_keys() {
        let kt = render(&def(SAMPLE), &enums()).unwrap();
        assert!(kt.contains("\"is_first_run\" to isFirstRun,"));
        assert!(kt.contains(
            "\"install_referrer_response_utm_source\" to installReferrerResponseUtmSource,"
        ));
        assert!(kt.contains("\"addon_ids\" to JSONArray(addonIds),"));
        assert!(kt.contains("\"mode\" to mode.toJSONString(),"));
        assert!(kt.contains("\"modes\" to JSONArray(modes.map { it.toJSONString() }),"));
        assert!(kt.contains("\"events\" to JsonObject(eventQueryValues),"));
    }

    #[test]
    fn test_record_follows_glean_naming() {
        let kt = render(&def(SAMPLE), &enums()).unwrap();
        assert!(kt.contains("NimbusSystem.recordedNimbusContext.set("));
        assert!(kt.contains("NimbusSystem.RecordedNimbusContextObject("));
        assert!(kt.contains(
            "eventQueryValues = NimbusSystem.RecordedNimbusContextObjectItemEventQueryValuesObject("
        ));
        assert!(
            kt.contains("daysOpenedInLast28 = eventQueryValues[DAYS_OPENED_IN_LAST_28]?.toInt(),")
        );
        assert!(kt.contains(
            "addonIds = NimbusSystem.RecordedNimbusContextObjectAddonIds(addonIds.toMutableList()),"
        ));
    }

    #[test]
    fn test_test_factory_defaults() {
        let kt = render(&def(SAMPLE), &enums()).unwrap();
        assert!(kt.contains("isFirstRun: Boolean = false,"));
        assert!(kt.contains("daysSinceInstall: Int? = null,"));
        assert!(kt.contains("addonIds: List<String> = emptyList(),"));
        assert!(kt.contains("mode: Mode = Mode.DARK_MODE,"));
    }

    #[test]
    fn test_sdk_builtins_are_not_part_of_the_class() {
        let block: TargetingBlock = serde_yaml::from_str(SAMPLE).unwrap();
        let d = block
            .with_builtins()
            .into_def(&[("Mode".to_string(), TypeRef::Enum("Mode".into()))].into())
            .unwrap();
        let kt = render(&d, &enums()).unwrap();
        assert!(!kt.contains("osVersion"));
    }

    #[test]
    fn test_queries_are_escaped() {
        assert_eq!(quoted("a\"b$c\\"), "\"a\\\"b\\$c\\\\\"");
    }

    #[test]
    fn test_no_event_queries_omits_event_values() {
        let d = def(r#"
            metric: { category: nimbus_system, name: recorded_nimbus_context }
            attributes:
              a: { type: Boolean, description: d }
        "#);
        let kt = render(&d, &enums()).unwrap();
        assert!(!kt.contains("ItemEventQueryValuesObject"));
        assert!(kt.contains("mapOf()"));
    }
}
