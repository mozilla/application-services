// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::collections::BTreeSet;

use url::Url;

use crate::FmlClient;
use crate::frontend::DocumentationLink;
use crate::intermediate_representation::FeatureDef;
use crate::targeting::AttributeSource;

#[derive(Debug, PartialEq, Default)]
pub struct FmlFeatureDescriptor {
    pub(crate) id: String,
    pub(crate) description: String,
    pub(crate) is_coenrolling: bool,
    pub(crate) documentation: Vec<DocumentationLink>,
    pub(crate) contacts: Vec<String>,
    pub(crate) meta_bug: Option<Url>,
    pub(crate) events: Vec<Url>,
    pub(crate) configurator: Option<Url>,
}

impl From<&FeatureDef> for FmlFeatureDescriptor {
    fn from(f: &FeatureDef) -> Self {
        Self {
            id: f.name(),
            description: f.doc(),
            is_coenrolling: f.allow_coenrollment,
            documentation: f.metadata.documentation.clone(),
            contacts: f.metadata.contacts.clone(),
            meta_bug: f.metadata.meta_bug.clone(),
            events: f.metadata.events.clone(),
            configurator: f.metadata.configurator.clone(),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct FmlTargetingAttribute {
    pub(crate) key: String,
    pub(crate) type_label: String,
    pub(crate) description: String,
    pub(crate) is_sdk_provided: bool,
    pub(crate) is_recorded: bool,
    pub(crate) is_deprecated: bool,
}

impl FmlClient {
    pub fn get_targeting_attributes(&self) -> Option<Vec<FmlTargetingAttribute>> {
        let targeting = self.manifest.targeting.as_ref()?;
        Some(
            targeting
                .attributes
                .iter()
                .map(|(key, attr)| FmlTargetingAttribute {
                    key: key.clone(),
                    type_label: attr.typ.to_string(),
                    description: attr.doc.clone(),
                    is_sdk_provided: attr.source == AttributeSource::Sdk,
                    is_recorded: attr.source == AttributeSource::App && !attr.deprecated,
                    is_deprecated: attr.deprecated,
                })
                .collect(),
        )
    }

    pub fn get_feature_ids(&self) -> Vec<String> {
        let mut res: BTreeSet<String> = Default::default();
        for (_, f) in self.manifest.iter_all_feature_defs() {
            res.insert(f.name());
        }
        res.into_iter().collect()
    }

    pub fn get_feature_descriptor(&self, id: String) -> Option<FmlFeatureDescriptor> {
        let (_, f) = self.manifest.find_feature(&id)?;
        Some(f.into())
    }

    pub fn get_feature_descriptors(&self) -> Vec<FmlFeatureDescriptor> {
        let mut res: Vec<_> = Default::default();
        for (_, f) in self.manifest.iter_all_feature_defs() {
            res.push(f.into());
        }
        res
    }
}

#[cfg(test)]
mod unit_tests {
    use super::*;
    use crate::{client::test_helper::client, error::Result};

    #[test]
    fn test_feature_ids() -> Result<()> {
        let client = client("./bundled_resouces.yaml", "testing")?;
        let result = client.get_feature_ids();

        assert_eq!(result, vec!["my_images", "my_strings"]);
        Ok(())
    }

    #[test]
    fn test_targeting_attributes_are_none_without_the_section() -> Result<()> {
        let client = client("./bundled_resouces.yaml", "testing")?;
        assert_eq!(client.get_targeting_attributes(), None);
        Ok(())
    }

    #[test]
    fn test_targeting_attributes_describe_the_declared_keys() -> Result<()> {
        let client = client("./targeting/app.fml.yaml", "release")?;
        let attributes = client.get_targeting_attributes().expect("has a section");
        let find = |key: &str| attributes.iter().find(|a| a.key == key).unwrap();

        assert_eq!(
            find("days_since_install"),
            &FmlTargetingAttribute {
                key: "days_since_install".into(),
                type_label: "Option<Int>".into(),
                description: "Whole days since the app was installed.".into(),
                is_sdk_provided: false,
                is_recorded: true,
                is_deprecated: false,
            }
        );
        let legacy = find("isFirstRun");
        assert!(legacy.is_deprecated && !legacy.is_recorded && !legacy.is_sdk_provided);
        assert_eq!(find("addon_ids").type_label, "List<String>");
        assert!(
            attributes
                .iter()
                .filter(|a| !a.is_deprecated)
                .all(|a| a.is_recorded != a.is_sdk_provided)
        );
        Ok(())
    }

    #[test]
    fn test_get_feature() -> Result<()> {
        let client = client("./bundled_resouces.yaml", "testing")?;

        let result = client.get_feature_descriptor("my_strings".to_string());
        assert!(result.is_some());
        assert_eq!(
            result.unwrap(),
            FmlFeatureDescriptor {
                id: "my_strings".to_string(),
                description: "Testing all the ways bundled text can work".to_string(),
                is_coenrolling: false,
                ..Default::default()
            }
        );

        let result = client.get_feature_descriptor("my_images".to_string());
        assert!(result.is_some());
        assert_eq!(
            result.unwrap(),
            FmlFeatureDescriptor {
                id: "my_images".to_string(),
                description: "Testing all the ways bundled images can work".to_string(),
                is_coenrolling: false,
                ..Default::default()
            }
        );

        Ok(())
    }
}
