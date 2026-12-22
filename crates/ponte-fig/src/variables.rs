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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_mode: Option<String>,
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
        let mut set_default_modes = HashMap::new();
        let mut mode_names = HashMap::new();
        let mut sets = Vec::with_capacity(raw_sets.len());

        for rs in raw_sets {
            set_names.insert(rs.guid, rs.name.clone());
            if let Some(first) = rs.modes.first() {
                set_default_modes.insert(rs.guid, first.name.clone());
            }
            let mut modes = Vec::with_capacity(rs.modes.len());
            // Values are keyed by mode name, so two modes of one set must not share one.
            let mut taken = HashSet::new();
            for m in rs.modes {
                let mut name = m.name;
                while !taken.insert(name.clone()) {
                    name = format!("{name} ({})", m.id);
                }
                mode_names.insert(m.id, name.clone());
                modes.push(VariableMode { id: m.id, name });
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
            let default_mode = rv.set_id.and_then(|sid| set_default_modes.get(&sid).cloned());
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
                    default_mode,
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
        // Every hop visits a new variable, so the chain ends within the table.
        while visited.insert(current) {
            let def = self.by_guid.get(&current)?;
            let val = if visited.len() == 1 && mode.is_some() {
                def.values_by_mode.get(mode?)?
            } else {
                mode.and_then(|m| def.values_by_mode.get(m))
                    .or_else(|| {
                        def.default_mode
                            .as_deref()
                            .and_then(|dm| def.values_by_mode.get(dm))
                    })
                    .or_else(|| def.values_by_mode.values().next())?
            };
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
                default_mode: Some("Dark".into()),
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
                default_mode: Some("Dark".into()),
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
                default_mode: None,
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
                default_mode: None,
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

    #[test]
    fn resolves_default_mode_and_rejects_unknown_explicit_mode() {
        let v = Guid::new(2, 1);
        let target = Guid::new(2, 2);
        let set_id = Guid::new(2, 10);
        let core_set_id = Guid::new(2, 20);

        let raw_sets = vec![
            RawVariableSetDef {
                guid: set_id,
                name: "Theme".into(),
                modes: vec![
                    crate::kiwi::RawVariableMode {
                        id: Guid::new(1, 1),
                        name: "Light".into(),
                    },
                    crate::kiwi::RawVariableMode {
                        id: Guid::new(1, 2),
                        name: "Dark".into(),
                    },
                ],
            },
            RawVariableSetDef {
                guid: core_set_id,
                name: "Core".into(),
                modes: vec![crate::kiwi::RawVariableMode {
                    id: Guid::new(1, 3),
                    name: "Default".into(),
                }],
            },
        ];
        let raw_vars = vec![
            RawVariableDef {
                guid: v,
                name: "bg".into(),
                set_id: Some(set_id),
                resolved_type: Some("COLOR".into()),
                values_by_mode: BTreeMap::from([
                    (
                        Guid::new(1, 1),
                        RawVarValue::Alias(target),
                    ),
                    (
                        Guid::new(1, 2),
                        RawVarValue::Color(Color::new(0.0, 0.0, 0.0, 1.0)),
                    ),
                ]),
            },
            RawVariableDef {
                guid: target,
                name: "white".into(),
                set_id: Some(core_set_id),
                resolved_type: Some("COLOR".into()),
                values_by_mode: BTreeMap::from([(
                    Guid::new(1, 3),
                    RawVarValue::Color(Color::new(1.0, 1.0, 1.0, 1.0)),
                )]),
            },
        ];
        let table = VariableTable::from_raw(raw_sets, raw_vars);
        // None picks default mode "Light" (white via alias), NOT alphabetical "Dark" (black).
        match table.resolve(&v, None) {
            Some(VariableValue::Color { value }) => assert_eq!(value.r, 1.0),
            other => panic!("expected white from Light default mode, got {other:?}"),
        }
        // Explicit unknown mode returns None instead of falling back to Dark.
        assert!(table.resolve(&v, Some("Night")).is_none());
        // Explicit Light mode crosses collection alias into Core's default mode.
        match table.resolve(&v, Some("Light")) {
            Some(VariableValue::Color { value }) => assert_eq!(value.r, 1.0),
            other => panic!("expected white from cross-collection alias, got {other:?}"),
        }
    }

    #[test]
    fn keeps_same_named_modes_and_follows_long_chains() {
        let set = Guid::new(3, 100);
        let modes = [Guid::new(3, 101), Guid::new(3, 102)];
        let raw_sets = vec![RawVariableSetDef {
            guid: set,
            name: "Theme".into(),
            modes: modes
                .map(|id| crate::kiwi::RawVariableMode {
                    id,
                    name: "Mode".into(),
                })
                .to_vec(),
        }];
        let raw_vars = (0..40u32)
            .map(|i| RawVariableDef {
                guid: Guid::new(3, i),
                name: format!("v{i}"),
                set_id: Some(set),
                resolved_type: None,
                values_by_mode: modes
                    .iter()
                    .enumerate()
                    .map(|(m, id)| {
                        let value = if i == 39 {
                            RawVarValue::Float(m as f32)
                        } else {
                            RawVarValue::Alias(Guid::new(3, i + 1))
                        };
                        (*id, value)
                    })
                    .collect(),
            })
            .collect();
        let table = VariableTable::from_raw(raw_sets, raw_vars);
        let names: Vec<&str> = table.sets[0].modes.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["Mode", "Mode (3:102)"]);
        for (value, name) in [0.0, 1.0].into_iter().zip(names) {
            match table.resolve(&Guid::new(3, 0), Some(name)) {
                Some(VariableValue::Float { value: v }) => assert_eq!(v, value),
                other => panic!("expected {value}, got {other:?}"),
            }
        }
    }
}
