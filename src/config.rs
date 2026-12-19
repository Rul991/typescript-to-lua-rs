//! Compiler options.

use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LuaTarget {
    #[default]
    Universal,
    Lua50,
    Lua51,
    Lua52,
    Lua53,
    Lua54,
    Lua55,
    LuaJit,
    Luau,
}

impl LuaTarget {
    pub fn parse(value: &str) -> Option<Self> {
        match value
            .to_ascii_lowercase()
            .replace(['-', '_', '.'], "")
            .as_str()
        {
            "universal" => Some(Self::Universal),
            "5.0" | "50" | "lua50" => Some(Self::Lua50),
            "5.1" | "51" | "lua51" => Some(Self::Lua51),
            "5.2" | "52" | "lua52" => Some(Self::Lua52),
            "5.3" | "53" | "lua53" => Some(Self::Lua53),
            "5.4" | "54" | "lua54" => Some(Self::Lua54),
            "5.5" | "55" | "lua55" => Some(Self::Lua55),
            "jit" | "luajit" => Some(Self::LuaJit),
            "luau" => Some(Self::Luau),
            _ => None,
        }
    }

    pub fn is_lua51_family(self) -> bool {
        matches!(
            self,
            LuaTarget::Universal | LuaTarget::Lua50 | LuaTarget::Lua51 | LuaTarget::LuaJit
        )
    }

    pub fn has_native_bitwise(self) -> bool {
        matches!(self, LuaTarget::Lua53 | LuaTarget::Lua54 | LuaTarget::Lua55)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LuaLibImportKind {
    #[default]
    Require,
    RequireMinimal,
    Inline,
    None,
}

impl LuaLibImportKind {
    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "require" => Some(Self::Require),
            "require-minimal" | "requireminimal" => Some(Self::RequireMinimal),
            "inline" => Some(Self::Inline),
            "none" => Some(Self::None),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ModuleKind {
    #[default]
    None,
    CommonJs,
    EsNext,
}

#[derive(Debug, Clone)]
pub struct CompilerOptions {
    pub lua_target: LuaTarget,
    pub lua_lib_import: LuaLibImportKind,
    pub no_header: bool,
    pub strict: bool,
    pub no_implicit_self: bool,
    pub preserve_const_enums: bool,
    pub source_map: bool,
    pub inline_source_map: bool,
    pub source_map_traceback: bool,
    pub remove_comments: bool,
    pub out_dir: Option<PathBuf>,
    pub root_dir: Option<PathBuf>,
    pub declaration: bool,
    pub no_implicit_global_variables: bool,
    pub module: ModuleKind,
    pub no_resolution: bool,
    pub experimental_decorators: bool,
    pub base_url: Option<PathBuf>,
    /// Directory containing the tsconfig (if any), used as the default base
    /// for `paths` and output path resolution.
    pub config_dir: Option<PathBuf>,
    pub paths: HashMap<String, Vec<String>>,
    pub no_resolve_paths: Vec<String>,
    pub source_root: Option<String>,
    pub lua_bundle: Option<PathBuf>,
    pub lua_bundle_entry: Option<PathBuf>,
    pub lua51_allow_try_catch_in_async_await: bool,
    pub extension: Option<String>,
    pub measure_performance: bool,
}

impl Default for CompilerOptions {
    fn default() -> Self {
        Self {
            lua_target: LuaTarget::Universal,
            lua_lib_import: LuaLibImportKind::Require,
            no_header: false,
            strict: false,
            no_implicit_self: false,
            preserve_const_enums: false,
            source_map: false,
            inline_source_map: false,
            source_map_traceback: false,
            remove_comments: false,
            out_dir: None,
            root_dir: None,
            declaration: false,
            no_implicit_global_variables: false,
            module: ModuleKind::None,
            no_resolution: false,
            experimental_decorators: false,
            base_url: None,
            config_dir: None,
            paths: HashMap::new(),
            no_resolve_paths: Vec::new(),
            source_root: None,
            lua_bundle: None,
            lua_bundle_entry: None,
            lua51_allow_try_catch_in_async_await: false,
            extension: None,
            measure_performance: false,
        }
    }
}

/// Matches a simple tsconfig-style glob (`*`, `**`, `?`) against a
/// slash-separated path. `*` does not cross `/`, `**` does.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    fn rec(
        p: &[char],
        t: &[char],
        memo: &mut HashMap<(usize, usize), bool>,
        pi: usize,
        ti: usize,
    ) -> bool {
        if let Some(v) = memo.get(&(pi, ti)) {
            return *v;
        }
        let res = if pi == p.len() {
            ti == t.len()
        } else if p[pi] == '*' {
            if pi + 1 < p.len() && p[pi + 1] == '*' {
                let mut next_pi = pi + 2;
                if next_pi < p.len() && p[next_pi] == '/' {
                    next_pi += 1;
                    rec(p, t, memo, next_pi, ti) || (ti < t.len() && rec(p, t, memo, pi, ti + 1))
                } else {
                    rec(p, t, memo, next_pi, ti) || (ti < t.len() && rec(p, t, memo, pi, ti + 1))
                }
            } else {
                rec(p, t, memo, pi + 1, ti)
                    || (ti < t.len() && t[ti] != '/' && rec(p, t, memo, pi, ti + 1))
            }
        } else if ti < t.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            if p[pi] == '?' && t[ti] == '/' {
                false
            } else {
                rec(p, t, memo, pi + 1, ti + 1)
            }
        } else {
            false
        };
        memo.insert((pi, ti), res);
        res
    }
    let mut memo = HashMap::new();
    rec(&p, &t, &mut memo, 0, 0)
}

/// Normalizes `.` and `..` components in a path without touching the
/// filesystem (wildcard characters are kept as ordinary components).
pub fn normalize_path_like(path: &std::path::Path) -> String {
    let mut prefix = String::new();
    let mut parts: Vec<String> = Vec::new();
    let s = path.to_string_lossy().replace('\\', "/");
    if s.starts_with('/') {
        prefix.push('/');
    }
    for comp in s.split('/') {
        if comp.is_empty() || comp == "." {
            continue;
        }
        if comp == ".." {
            if let Some(last) = parts.last() {
                if last != ".." {
                    parts.pop();
                    continue;
                }
            }
            if prefix.is_empty() {
                parts.push("..".to_string());
            }
        } else {
            parts.push(comp.to_string());
        }
    }
    format!("{}{}", prefix, parts.join("/"))
}
