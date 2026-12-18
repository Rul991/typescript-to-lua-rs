//! Embedded TypeScriptToLua Lua standard library ("lualib").
//!
//! The runtime library files are taken from TypeScriptToLua (MIT licensed) and
//! embedded at build time by `build.rs`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use crate::config::{LuaLibImportKind, LuaTarget};
use crate::lua_ast::{Expr, Stmt};

mod generated {
    include!(concat!(env!("OUT_DIR"), "/lualib_data.rs"));
}

#[derive(Debug, Clone, Default)]
pub struct LuaLib {
    features: BTreeSet<String>,
}

#[derive(serde::Deserialize)]
struct ModuleInfo {
    exports: Vec<String>,
    #[serde(default)]
    dependencies: Vec<String>,
}

fn module_info() -> &'static BTreeMap<String, ModuleInfo> {
    static INFO: OnceLock<BTreeMap<String, ModuleInfo>> = OnceLock::new();
    INFO.get_or_init(|| {
        serde_json::from_str(generated::MODULE_INFO_JSON)
            .expect("embedded lualib_module_info.json is valid")
    })
}

fn find_feature_file(target: LuaTarget, feature: &str) -> Option<&'static str> {
    let lookup = |files: &'static [(&'static str, &'static str)]| {
        files
            .iter()
            .find(|(name, _)| *name == feature)
            .map(|(_, content)| *content)
    };
    if target == LuaTarget::Lua50 {
        if let Some(found) = lookup(generated::FILES_LUA50) {
            return Some(found);
        }
    }
    lookup(generated::FILES_UNIVERSAL)
}

impl LuaLib {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn use_feature(&mut self, feature: &str) {
        if !module_info().contains_key(feature) {
            debug_assert!(false, "unknown lualib feature: {feature}");
        }
        self.features.insert(feature.to_string());
    }

    pub fn features(&self) -> impl Iterator<Item = &str> {
        self.features.iter().map(|s| s.as_str())
    }

    pub fn is_empty(&self) -> bool {
        self.features.is_empty()
    }

    pub fn has_feature(&self, feature: &str) -> bool {
        self.features.contains(feature)
    }

    fn closure_features(&self) -> Vec<String> {
        let info = module_info();
        let mut result = Vec::new();
        let mut visiting = BTreeSet::new();
        let mut visited = BTreeSet::new();

        fn visit(
            feature: &str,
            info: &BTreeMap<String, ModuleInfo>,
            visiting: &mut BTreeSet<String>,
            visited: &mut BTreeSet<String>,
            result: &mut Vec<String>,
        ) {
            if visited.contains(feature) || visiting.contains(feature) {
                return;
            }
            let Some(module) = info.get(feature) else {
                return;
            };
            visiting.insert(feature.to_string());
            for dep in &module.dependencies {
                if dep != feature {
                    visit(dep, info, visiting, visited, result);
                }
            }
            visiting.remove(feature);
            visited.insert(feature.to_string());
            result.push(feature.to_string());
        }

        for feature in &self.features {
            visit(feature, info, &mut visiting, &mut visited, &mut result);
        }
        result
    }

    /// Returns the `local __TS__X = ____lualib.__TS__X` aliases for require mode.
    pub fn require_aliases(&self) -> Vec<Stmt> {
        let info = module_info();
        let mut exports: BTreeSet<String> = BTreeSet::new();
        for feature in &self.features {
            if let Some(module) = info.get(feature) {
                for export in &module.exports {
                    exports.insert(export.clone());
                }
            }
        }
        exports
            .into_iter()
            .map(|name| Stmt::Local {
                names: vec![name.clone()],
                values: vec![Expr::field(Expr::ident("____lualib"), &name)],
            })
            .collect()
    }

    pub fn inline_source(&self, target: LuaTarget) -> String {
        let mut out = String::new();
        for feature in self.closure_features() {
            if let Some(source) = find_feature_file(target, &feature) {
                // Feature files that define one function are `local function ...`; when
                // concatenated all names remain in scope for later chunks.
                out.push_str(source);
                if !out.ends_with('\n') {
                    out.push('\n');
                }
            }
        }
        out
    }

    /// Builds a lualib bundle containing only the given features and their
    /// dependencies, for `luaLibImport: "require-minimal"`.
    pub fn minimal_bundle_source(target: LuaTarget, features: &[String]) -> String {
        let info = module_info();
        let lualib = LuaLib {
            features: features
                .iter()
                .filter(|feature| info.contains_key(feature.as_str()))
                .cloned()
                .collect(),
        };
        let mut out = lualib.inline_source(target);
        let mut exports: Vec<String> = Vec::new();
        for feature in &lualib.features {
            if let Some(module) = info.get(feature) {
                for export in &module.exports {
                    if !exports.contains(export) {
                        exports.push(export.clone());
                    }
                }
            }
        }
        out.push_str("\nreturn {\n");
        for (index, export) in exports.iter().enumerate() {
            if index > 0 {
                out.push_str(",\n");
            }
            out.push_str(&format!("  {export} = {export}"));
        }
        out.push_str("\n}\n");
        out
    }

    pub fn bundle_source(target: LuaTarget) -> &'static str {
        if target == LuaTarget::Lua50 {
            if let Some(found) = generated::FILES_LUA50
                .iter()
                .find(|(name, _)| *name == "lualib_bundle")
                .map(|(_, c)| *c)
            {
                return found;
            }
        }
        generated::FILES_UNIVERSAL
            .iter()
            .find(|(name, _)| *name == "lualib_bundle")
            .map(|(_, content)| *content)
            .expect("lualib bundle is embedded")
    }

    /// Build the prelude statements for this file's used features.
    pub fn prelude(&self, _target: LuaTarget, import_kind: LuaLibImportKind) -> Vec<Stmt> {
        if self.features.is_empty() {
            return Vec::new();
        }
        match import_kind {
            LuaLibImportKind::None | LuaLibImportKind::Inline => Vec::new(),
            LuaLibImportKind::Require | LuaLibImportKind::RequireMinimal => {
                let mut stmts = vec![Stmt::Local {
                    names: vec!["____lualib".to_string()],
                    values: vec![Expr::call_name("require", vec![Expr::str("lualib_bundle")])],
                }];
                stmts.extend(self.require_aliases());
                stmts
            }
        }
    }

    pub fn inline_preamble(&self, target: LuaTarget) -> String {
        if self.features.is_empty() {
            return String::new();
        }
        let mut out = String::from("-- Lua Library inline imports\n");
        out.push_str(&self.inline_source(target));
        out.push_str("-- End of Lua Library inline imports\n");
        out
    }
}
