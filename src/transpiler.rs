use std::collections::HashMap;
use std::path::{Path, PathBuf};

use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_parser::Parser;
use oxc_span::SourceType;

use crate::config::{CompilerOptions, LuaLibImportKind};
use crate::printer::print_lua;
use crate::transform::{CommentInfo, ModuleInfo, ResolvedModule, Transform, Ty};

pub const HEADER: &str = "--[[ Generated with TypeScriptToLua (Rust port) ]]\n";

#[derive(Debug, Clone)]
pub struct TranspileResult {
    pub code: String,
    pub lualib_features: Vec<String>,
    pub used_imports: std::collections::HashSet<String>,
}

pub type ModuleExports = ModuleInfo;

#[derive(Debug, Clone, Default)]
pub struct ProjectIndex {
    pub files: HashMap<PathBuf, ModuleExports>,
    pub external_modules: HashMap<String, ModuleExports>,
    pub globals: HashMap<String, (Ty, Option<String>)>,
}

fn source_type_for(filename: &str) -> SourceType {
    SourceType::from_path(filename).unwrap_or_else(|_| SourceType::ts())
}

fn extract_comments(source: &str, program: &Program) -> Vec<CommentInfo> {
    program
        .comments
        .iter()
        .map(|comment| {
            let span = comment.content_span();
            let start = span.start as usize;
            let end = span.end as usize;
            let text = source.get(start..end).unwrap_or("").to_string();
            CommentInfo {
                start: comment.span.start,
                end: comment.span.end,
                text,
            }
        })
        .collect()
}

pub fn transpile_source(
    source: &str,
    filename: &str,
    options: &CompilerOptions,
) -> Result<TranspileResult, String> {
    transpile_with_modules(source, filename, options, HashMap::new())
}

fn transpile_with_modules(
    source: &str,
    filename: &str,
    options: &CompilerOptions,
    module_map: HashMap<String, ResolvedModule>,
) -> Result<TranspileResult, String> {
    transpile_with_modules_and_globals(source, filename, options, module_map, HashMap::new())
}

fn transpile_with_modules_and_globals(
    source: &str,
    filename: &str,
    options: &CompilerOptions,
    module_map: HashMap<String, ResolvedModule>,
    ambient_globals: HashMap<String, (Ty, Option<String>)>,
) -> Result<TranspileResult, String> {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, source_type_for(filename)).parse();
    if !parsed.errors.is_empty() {
        let message = parsed
            .errors
            .iter()
            .map(|e| format!("{e:?}"))
            .collect::<Vec<_>>()
            .join("\n");
        return Err(format!("Failed to parse {filename}: {message}"));
    }
    let program = parsed.program;
    let comments = extract_comments(source, &program);
    let used_imports = crate::transform::collect_value_identifiers(&program);

    let mut transformer = Transform::new(source, filename, options, comments);
    transformer.used_import_names = used_imports.clone();
    transformer.module_map = module_map;
    transformer.ambient_globals = ambient_globals;
    let statements = transformer.transform_program(&program);
    if !transformer.errors.is_empty() {
        return Err(transformer.errors.join("\n"));
    }
    let lualib = transformer.lualib;
    let lualib_features: Vec<String> = lualib.features().map(|s| s.to_string()).collect();

    let mut code = String::new();
    if !options.no_header {
        code.push_str(HEADER);
    }
    match options.lua_lib_import {
        LuaLibImportKind::Inline => {
            if !lualib.is_empty() {
                code.push_str(&lualib.inline_preamble(options.lua_target));
            }
            code.push_str(&print_lua(&statements));
        }
        _ => {
            let mut all = lualib.prelude(options.lua_target, options.lua_lib_import);
            all.extend(statements);
            code.push_str(&print_lua(&all));
        }
    }
    if !code.ends_with('\n') {
        code.push('\n');
    }
    Ok(TranspileResult {
        code,
        lualib_features,
        used_imports,
    })
}

pub fn build_project_index(files: &[(PathBuf, String)], options: &CompilerOptions) -> ProjectIndex {
    let mut index = ProjectIndex::default();
    // First pass: exports and ambient modules from every file.
    for (path, source) in files {
        let allocator = Allocator::default();
        let filename = path.to_string_lossy().to_string();
        let parsed = Parser::new(&allocator, source, source_type_for(&filename)).parse();
        if !parsed.errors.is_empty() {
            continue;
        }
        let program = parsed.program;
        let comments = extract_comments(source, &program);
        let mut transformer = Transform::new(source, filename.clone(), options, comments);
        let exports = transformer.scan_exports(&program);
        let key = std::fs::canonicalize(path).unwrap_or_else(|_| path.clone());
        index.files.insert(key, exports);

        let comments = extract_comments(source, &program);
        let mut transformer = Transform::new(source, filename, options, comments);
        let external = transformer.scan_external_modules(&program);
        for (name, info) in external {
            index.external_modules.insert(name, info);
        }
    }
    // Second pass: global declarations, with imports resolved against the index
    // so ambient types can reference types from other project files.
    let root = options
        .root_dir
        .clone()
        .or_else(|| options.config_dir.clone())
        .unwrap_or_else(|| PathBuf::from("."));
    for (path, source) in files {
        let allocator = Allocator::default();
        let filename = path.to_string_lossy().to_string();
        let parsed = Parser::new(&allocator, source, source_type_for(&filename)).parse();
        if !parsed.errors.is_empty() {
            continue;
        }
        let program = parsed.program;
        let comments = extract_comments(source, &program);
        let mut transformer = Transform::new(source, filename, options, comments);
        let specifiers = collect_module_specifiers(&program);
        let current_canon = std::fs::canonicalize(path).unwrap_or_else(|_| path.clone());
        transformer.module_map =
            build_module_map(&current_canon, &specifiers, &root, &index, options);
        let globals = transformer.scan_global_ambients(&program);
        for (name, (ty, custom)) in globals {
            if let Some((existing, existing_custom)) = index.globals.get(&name).cloned() {
                index.globals.insert(
                    name,
                    (
                        crate::transform::merge_ty(&existing, &ty),
                        custom.or(existing_custom),
                    ),
                );
            } else {
                index.globals.insert(name, (ty, custom));
            }
        }
    }
    index
}

pub fn collect_module_specifiers<'a>(program: &Program<'a>) -> Vec<String> {
    let mut out = Vec::new();
    for stmt in &program.body {
        match stmt {
            Statement::ImportDeclaration(import) => {
                out.push(import.source.value.to_string());
            }
            Statement::ExportNamedDeclaration(export) => {
                if let Some(source) = &export.source {
                    out.push(source.value.to_string());
                }
            }
            Statement::ExportAllDeclaration(export) => {
                out.push(export.source.value.to_string());
            }
            Statement::TSImportEqualsDeclaration(imp) => {
                if let TSModuleReference::ExternalModuleReference(ext) = &imp.module_reference {
                    out.push(ext.expression.value.to_string());
                }
            }
            _ => {}
        }
    }
    out
}

fn resolve_relative_target(current_file: &Path, spec: &str) -> Option<PathBuf> {
    let base = current_file.parent()?;
    let joined = base.join(spec);
    let mut candidates: Vec<PathBuf> = Vec::new();
    let joined_str = joined.to_string_lossy().to_string();
    if joined_str.ends_with(".ts") || joined_str.ends_with(".tsx") || joined_str.ends_with(".d.ts")
    {
        candidates.push(joined.clone());
    }
    for ext in [".ts", ".tsx", ".d.ts"] {
        let mut os = joined.as_os_str().to_os_string();
        os.push(ext);
        candidates.push(PathBuf::from(os));
    }
    candidates.push(joined.join("index.ts"));
    candidates.push(joined.join("index.tsx"));
    candidates.push(joined.clone());
    for cand in candidates {
        if cand.is_file() {
            return std::fs::canonicalize(&cand).ok().or(Some(cand));
        }
    }
    None
}

fn compute_require_path(target: &Path, root: &Path) -> Option<String> {
    let rel = target.strip_prefix(root).ok()?;
    let mut parts: Vec<String> = Vec::new();
    for comp in rel.components() {
        match comp {
            std::path::Component::Normal(s) => parts.push(s.to_string_lossy().to_string()),
            std::path::Component::CurDir => {}
            _ => return None,
        }
    }
    if parts.is_empty() {
        return None;
    }
    let last = parts.last_mut().unwrap();
    for ext in [".d.ts", ".tsx", ".ts", ".mts", ".cts"] {
        if let Some(stripped) = last.strip_suffix(ext) {
            *last = stripped.to_string();
            break;
        }
    }
    for part in &mut parts {
        *part = part.replace('.', "_");
    }
    Some(parts.join("."))
}

fn resolve_target_candidates(base: &Path) -> Option<PathBuf> {
    let joined_str = base.to_string_lossy().to_string();
    let mut candidates: Vec<PathBuf> = Vec::new();
    if joined_str.ends_with(".ts") || joined_str.ends_with(".tsx") || joined_str.ends_with(".d.ts")
    {
        candidates.push(base.to_path_buf());
    }
    for ext in [".ts", ".tsx", ".d.ts"] {
        let mut os = base.as_os_str().to_os_string();
        os.push(ext);
        candidates.push(PathBuf::from(os));
    }
    candidates.push(base.join("index.ts"));
    candidates.push(base.join("index.tsx"));
    candidates.push(base.to_path_buf());
    for cand in candidates {
        if cand.is_file() {
            return std::fs::canonicalize(&cand).ok().or(Some(cand));
        }
    }
    None
}

fn resolve_with_paths(spec: &str, options: &CompilerOptions) -> Option<(PathBuf, PathBuf)> {
    // Returns (target_file, root_for_relative_require)
    let base = options
        .base_url
        .clone()
        .or_else(|| options.config_dir.clone())
        .or_else(|| options.root_dir.clone());
    if !options.paths.is_empty() {
        let base_dir = base.clone().unwrap_or_else(|| PathBuf::from("."));
        for (pattern, targets) in &options.paths {
            let matched_capture = if let Some(star) = pattern.find('*') {
                let prefix = &pattern[..star];
                let suffix = &pattern[star + 1..];
                if spec.starts_with(prefix)
                    && spec.ends_with(suffix)
                    && spec.len() >= prefix.len() + suffix.len()
                {
                    Some(spec[prefix.len()..spec.len() - suffix.len()].to_string())
                } else {
                    None
                }
            } else if pattern == spec {
                Some(String::new())
            } else {
                None
            };
            let Some(capture) = matched_capture else {
                continue;
            };
            for target in targets {
                let target_str = target.replace('*', &capture);
                let candidate = base_dir.join(&target_str);
                if let Some(found) = resolve_target_candidates(&candidate) {
                    let root = options.root_dir.clone().unwrap_or_else(|| base_dir.clone());
                    return Some((found, root));
                }
            }
        }
    }
    if let Some(base_url) = &options.base_url {
        let candidate = base_url.join(spec);
        if let Some(found) = resolve_target_candidates(&candidate) {
            let root = options.root_dir.clone().unwrap_or_else(|| base_url.clone());
            return Some((found, root));
        }
    }
    None
}

fn build_module_map(
    current_file: &Path,
    specifiers: &[String],
    root: &Path,
    project: &ProjectIndex,
    options: &CompilerOptions,
) -> HashMap<String, ResolvedModule> {
    let mut map = HashMap::new();
    let root_canon = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    for spec in specifiers {
        let no_resolve = options
            .no_resolve_paths
            .iter()
            .any(|pat| crate::config::glob_match(pat, spec) || pat == spec);
        if no_resolve {
            let exports = project.external_modules.get(spec).cloned();
            map.insert(
                spec.clone(),
                ResolvedModule {
                    require_path: spec.clone(),
                    exports,
                },
            );
            continue;
        }
        if spec.starts_with('.') || spec.starts_with('/') {
            if let Some(target) = resolve_relative_target(current_file, spec) {
                let exports = project.files.get(&target).cloned();
                let require_path = compute_require_path(&target, &root_canon)
                    .unwrap_or_else(|| crate::transform::fallback_normalize_specifier(spec));
                map.insert(
                    spec.clone(),
                    ResolvedModule {
                        require_path,
                        exports,
                    },
                );
                continue;
            }
        }
        if !spec.starts_with('.') && !spec.starts_with('/') {
            if let Some(exports) = project.external_modules.get(spec).cloned() {
                map.insert(
                    spec.clone(),
                    ResolvedModule {
                        require_path: spec.clone(),
                        exports: Some(exports),
                    },
                );
                continue;
            }
            if let Some((target, path_root)) = resolve_with_paths(spec, options) {
                let exports = project.files.get(&target).cloned();
                let require_root = std::fs::canonicalize(&path_root).unwrap_or(path_root);
                if let Some(require_path) = compute_require_path(&target, &require_root) {
                    map.insert(
                        spec.clone(),
                        ResolvedModule {
                            require_path,
                            exports,
                        },
                    );
                    continue;
                }
            }
        }
        let exports = project.external_modules.get(spec).cloned();
        map.insert(
            spec.clone(),
            ResolvedModule {
                require_path: spec.clone(),
                exports,
            },
        );
    }
    map
}

pub fn transpile_file_in_project(
    source: &str,
    path: &Path,
    options: &CompilerOptions,
    project: &ProjectIndex,
    root_dir: &Path,
) -> Result<TranspileResult, String> {
    let allocator = Allocator::default();
    let filename = path.to_string_lossy().to_string();
    let parsed = Parser::new(&allocator, source, source_type_for(&filename)).parse();
    if !parsed.errors.is_empty() {
        let message = parsed
            .errors
            .iter()
            .map(|e| format!("{e:?}"))
            .collect::<Vec<_>>()
            .join("\n");
        return Err(format!("Failed to parse {filename}: {message}"));
    }
    let program = parsed.program;
    let specifiers = collect_module_specifiers(&program);
    let current_canon = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let module_map = build_module_map(&current_canon, &specifiers, root_dir, project, options);
    transpile_with_modules_and_globals(
        source,
        &filename,
        options,
        module_map,
        project.globals.clone(),
    )
}
