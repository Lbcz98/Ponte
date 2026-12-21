use std::collections::{BTreeMap, HashMap, HashSet};

use ponte_core::{Color, Guid};
use serde::{Deserialize, Serialize};

use crate::kiwi::{RawVarValue, RawVariableDef, RawVariableSetDef};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VariableMode {
    pub id: Guid,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VariableSet {
    pub guid: Guid,
    pub name: String,
    pub modes: Vec<VariableMode>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum VariableValue {
    Bool { value: bool },
    Float { value: f32 },
    Text { value: String },
    Color { value: Color },
    Alias { target: Guid },
    Other { kind_name: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VariableDef {
    pub guid: Guid,
    pub name: String,
    pub collection: Option<String>,
    pub resolved_type: Option<String>,
    pub values_by_mode: BTreeMap<String, VariableValue>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VariableTable {
    pub sets: Vec<VariableSet>,
    pub by_guid: HashMap<Guid, VariableDef>,
}

impl VariableTable {
    pub fn from_raw(raw_sets: Vec<RawVariableSetDef>, raw_vars: Vec<RawVariableDef>) -> Self {
        let mut set_names = HashMap::new();
        let mut mode_names = HashMap::new();
        let mut sets = Vec::with_capacity(raw_sets.len());

        for rs in raw_sets {
            set_names.insert(rs.guid, rs.name.clone());
            let mut modes = Vec::with_capacity(rs.modes.len());
            for m in rs.modes {
                mode_names.insert(m.id, m.name.clone());
                modes.push(VariableMode {
                    id: m.id,
                    name: m.name,
                });
            }
            sets.push(VariableSet {
                guid: rs.guid,
                name: rs.name,
                modes,
            });
        }

        let mut by_guid = HashMap::with_capacity(raw_vars.len());
        for rv in raw_vars {
            let collection = rv.set_id.and_then(|sid| set_names.get(&sid).cloned());
            let mut values_by_mode = BTreeMap::new();
            for (mid, val) in rv.values_by_mode {
                let mname = mode_names
                    .get(&mid)
                    .cloned()
                    .unwrap_or_else(|| mid.to_string());
                let mapped = match val {
                    RawVarValue::Bool(v) => VariableValue::Bool { value: v },
                    RawVarValue::Float(v) => VariableValue::Float { value: v },
                    RawVarValue::Text(v) => VariableValue::Text { value: v },
                    RawVarValue::Color(v) => VariableValue::Color { value: v },
                    RawVarValue::Alias(target) => VariableValue::Alias { target },
                    RawVarValue::Other(kind_name) => VariableValue::Other { kind_name },
                };
                values_by_mode.insert(mname, mapped);
            }
            by_guid.insert(
                rv.guid,
                VariableDef {
                    guid: rv.guid,
                    name: rv.name,
                    collection,
                    resolved_type: rv.resolved_type,
                    values_by_mode,
                },
            );
        }

        Self { sets, by_guid }
    }

    pub fn name_of(&self, guid: &Guid) -> Option<&str> {
        self.by_guid.get(guid).map(|v| v.name.as_str())
    }

    /// Resolve a variable value in an optional mode, following alias chains with cycle protection.
    pub fn resolve(&self, guid: &Guid, mode: Option<&str>) -> Option<VariableValue> {
        let mut current = *guid;
        let mut visited = HashSet::new();
        for _ in 0..16 {
            if !visited.insert(current) {
                return None;
            }
            let def = self.by_guid.get(&current)?;
            let val = mode
                .and_then(|m| def.values_by_mode.get(m))
                .or_else(|| def.values_by_mode.values().next())?;
            match val {
                VariableValue::Alias { target } => current = *target,
                other => return Some(other.clone()),
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_alias_chains_and_stops_on_cycles() {
        let mut by_guid = HashMap::new();
        let a = Guid::new(1, 1);
        let b = Guid::new(1, 2);
        let c = Guid::new(1, 3);
        let d = Guid::new(1, 4);

        by_guid.insert(
            a,
            VariableDef {
                guid: a,
                name: "semantic/bg".into(),
                collection: Some("Semantic".into()),
                resolved_type: Some("COLOR".into()),
                values_by_mode: BTreeMap::from([(
                    "Dark".into(),
                    VariableValue::Alias { target: b },
                )]),
            },
        );
        by_guid.insert(
            b,
            VariableDef {
                guid: b,
                name: "core/black".into(),
                collection: Some("Core".into()),
                resolved_type: Some("COLOR".into()),
                values_by_mode: BTreeMap::from([(
                    "Dark".into(),
                    VariableValue::Color {
                        value: Color::new(0.0, 0.0, 0.0, 1.0),
                    },
                )]),
            },
        );
        by_guid.insert(
            c,
            VariableDef {
                guid: c,
                name: "cycle/1".into(),
                collection: None,
                resolved_type: None,
                values_by_mode: BTreeMap::from([(
                    "Default".into(),
                    VariableValue::Alias { target: d },
                )]),
            },
        );
        by_guid.insert(
            d,
            VariableDef {
                guid: d,
                name: "cycle/2".into(),
                collection: None,
                resolved_type: None,
                values_by_mode: BTreeMap::from([(
                    "Default".into(),
                    VariableValue::Alias { target: c },
                )]),
            },
        );

        let table = VariableTable {
            sets: Vec::new(),
            by_guid,
        };
        assert!(matches!(
            table.resolve(&a, Some("Dark")),
            Some(VariableValue::Color { .. })
        ));
        assert!(table.resolve(&c, Some("Default")).is_none());
    }
}
