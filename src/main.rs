use clap::Parser as ClapParser;

use tstl_rs::config::{normalize_path_like, CompilerOptions, LuaLibImportKind, LuaTarget};
use tstl_rs::lualib::LuaLib;

#[derive(Debug, ClapParser)]
#[command(
    name = "tstl",
    version,
    about = "TypeScript to Lua transpiler (Rust port)"
)]
struct Cli {
    /// Input TypeScript files
    files: Vec<String>,

    /// Path to a tsconfig.json
    #[arg(short, long, num_args = 0..=1, default_missing_value = "true")]
    project: Option<String>,

    /// Output directory
    #[arg(long, alias = "outDir")]
    out_dir: Option<String>,

    /// Root directory of input files
    #[arg(long, alias = "rootDir")]
    root_dir: Option<String>,

    /// Lua language target
    #[arg(long, alias = "luaTarget")]
    lua_target: Option<String>,

    /// How to import the Lua standard library
    #[arg(long, alias = "luaLibImport")]
    lua_lib_import: Option<String>,

    /// Do not emit the header comment
    #[arg(long, alias = "noHeader")]
    no_header: bool,

    /// Do not emit implicit self parameters
    #[arg(long, alias = "noImplicitSelf")]
    no_implicit_self: bool,

    /// Preserve const enums at runtime
    #[arg(long, alias = "preserveConstEnums")]
    preserve_const_enums: bool,

    /// Treat all files as strict mode
    #[arg(long)]
    strict: bool,

    /// Enable legacy experimental decorators
    #[arg(long, alias = "experimentalDecorators")]
    experimental_decorators: bool,

    /// Emit source maps (currently parsed but no-op)
    #[arg(long, alias = "sourceMap")]
    source_map: bool,

    /// Inline source maps (currently parsed but no-op)
    #[arg(long, alias = "inlineSourceMap")]
    inline_source_map: bool,

    /// Source map traceback helper (currently parsed but no-op)
    #[arg(long, alias = "sourceMapTraceback")]
    source_map_traceback: bool,

    /// Disallow implicit global variables
    #[arg(long, alias = "noImplicitGlobalVariables")]
    no_implicit_global_variables: bool,

    /// Remove comments
    #[arg(long, alias = "removeComments")]
    remove_comments: bool,

    /// Paths which should not be resolved (comma separated)
    #[arg(long, alias = "noResolvePaths", value_delimiter = ',')]
    no_resolve_paths: Vec<String>,

    /// Base URL used for module resolution
    #[arg(long, alias = "baseUrl")]
    base_url: Option<String>,

    /// Print performance measurements
    #[arg(long, alias = "measurePerformance")]
    measure_performance: bool,
}

fn main() {
    let cli = Cli::parse();
    let mut options = CompilerOptions::default();
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let mut input_files: Vec<std::path::PathBuf> = cli
        .files
        .iter()
        .map(|f| {
            let p = std::path::PathBuf::from(f);
            if p.is_absolute() {
                p
            } else {
                cwd.join(p)
            }
        })
        .collect();
    let mut project_root: Option<std::path::PathBuf> = None;

    let explicit_files = !cli.files.is_empty();
    let project_path = if let Some(project) = &cli.project {
        Some(if project == "true" {
            std::path::PathBuf::from("tsconfig.json")
        } else {
            let p = std::path::PathBuf::from(project);
            if p.is_dir() {
                p.join("tsconfig.json")
            } else {
                p
            }
        })
    } else if explicit_files {
        // With explicit input files, still pick up options and ambient
        // declarations from the nearest tsconfig without compiling its file set.
        find_tsconfig(&common_parent(&input_files)).or_else(|| find_tsconfig(&cwd))
    } else {
        find_tsconfig(&cwd)
    };

    if let Some(path) = project_path {
        if explicit_files && cli.project.is_none() {
            let mut tsconfig_files = Vec::new();
            match load_tsconfig(&path, &mut options, &mut tsconfig_files) {
                Ok(root) => {
                    for file in tsconfig_files {
                        if file.to_string_lossy().ends_with(".d.ts")
                            && !input_files.contains(&file)
                        {
                            input_files.push(file);
                        }
                    }
                    project_root = Some(root);
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    std::process::exit(1);
                }
            }
        } else {
            match load_tsconfig(&path, &mut options, &mut input_files) {
                Ok(root) => project_root = Some(root),
                Err(e) => {
                    eprintln!("error: {e}");
                    std::process::exit(1);
                }
            }
        }
    }

    options.config_dir = project_root.clone();

    if input_files.is_empty() {
        // Default: all .ts files in the current directory (excluding node_modules/outDir).
        let mut opts = options.clone();
        let root = project_root
            .clone()
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        collect_ts_files(&root, &mut opts, &mut input_files);
    }

    if let Some(out_dir) = &cli.out_dir {
        let p = std::path::PathBuf::from(out_dir);
        options.out_dir = Some(if p.is_absolute() { p } else { cwd.join(p) });
    }
    if let Some(root_dir) = &cli.root_dir {
        let p = std::path::PathBuf::from(root_dir);
        options.root_dir = Some(if p.is_absolute() { p } else { cwd.join(p) });
    }
    if let Some(target) = &cli.lua_target {
        match LuaTarget::parse(target) {
            Some(t) => options.lua_target = t,
            None => {
                eprintln!("error: invalid luaTarget '{target}'");
                std::process::exit(1);
            }
        }
    }
    if let Some(kind) = &cli.lua_lib_import {
        match LuaLibImportKind::parse(kind) {
            Some(k) => options.lua_lib_import = k,
            None => {
                eprintln!("error: invalid luaLibImport '{kind}'");
                std::process::exit(1);
            }
        }
    }
    if cli.no_header {
        options.no_header = true;
    }
    if cli.no_implicit_self {
        options.no_implicit_self = true;
    }
    if cli.preserve_const_enums {
        options.preserve_const_enums = true;
    }
    if cli.strict {
        options.strict = true;
    }
    if cli.experimental_decorators {
        options.experimental_decorators = true;
    }
    if cli.source_map {
        options.source_map = true;
    }
    if cli.inline_source_map {
        options.inline_source_map = true;
    }
    if cli.source_map_traceback {
        options.source_map_traceback = true;
    }
    if cli.no_implicit_global_variables {
        options.no_implicit_global_variables = true;
    }
    if cli.remove_comments {
        options.remove_comments = true;
    }
    if !cli.no_resolve_paths.is_empty() {
        options.no_resolve_paths = cli.no_resolve_paths.clone();
    }
    if let Some(base_url) = &cli.base_url {
        let p = std::path::PathBuf::from(base_url);
        options.base_url = Some(if p.is_absolute() { p } else { cwd.join(p) });
    }
    if cli.measure_performance {
        options.measure_performance = true;
    }

    if input_files.is_empty() {
        eprintln!("error: no input files");
        std::process::exit(1);
    }

    // Determine root directory for output path calculation.
    let root_dir = options
        .root_dir
        .clone()
        .or_else(|| project_root.clone())
        .unwrap_or_else(|| common_parent(&input_files));
    let emit_base = options
        .out_dir
        .clone()
        .unwrap_or_else(|| project_root.clone().unwrap_or_else(|| root_dir.clone()));

    let mut had_error = false;
    let mut perf = Performance::new(options.measure_performance);
    let create_program_start = std::time::Instant::now();
    let mut file_sources: Vec<(std::path::PathBuf, String)> = Vec::new();
    for file in &input_files {
        match std::fs::read_to_string(file) {
            Ok(source) => file_sources.push((file.clone(), source)),
            Err(e) => {
                eprintln!("error: cannot read {}: {e}", file.display());
                had_error = true;
            }
        }
    }
    // Follow triple-slash declaration references outside tsconfig include/files.
    let mut seen_sources: std::collections::HashSet<std::path::PathBuf> = file_sources
        .iter()
        .map(|(p, _)| std::fs::canonicalize(p).unwrap_or_else(|_| p.clone()))
        .collect();
    let mut scan_index = 0;
    while scan_index < file_sources.len() {
        let (path, source) = file_sources[scan_index].clone();
        scan_index += 1;
        for reference in extract_reference_paths(&source) {
            if !reference.ends_with(".d.ts") {
                continue;
            }
            let base = path.parent().unwrap_or_else(|| std::path::Path::new("."));
            let referenced =
                std::path::PathBuf::from(normalize_path_like(&base.join(&reference)));
            let key = std::fs::canonicalize(&referenced).unwrap_or_else(|_| referenced.clone());
            if seen_sources.insert(key) {
                if let Ok(text) = std::fs::read_to_string(&referenced) {
                    file_sources.push((referenced, text));
                }
            }
        }
    }
    let project = tstl_rs::transpiler::build_project_index(&file_sources, &options);
    perf.add_duration("createProgram", create_program_start.elapsed());

    let mut used_lualib_features = std::collections::BTreeSet::new();
    let mut emitted_files: Vec<std::path::PathBuf> = Vec::new();
    for (file, source) in &file_sources {
        if file.to_string_lossy().ends_with(".d.ts") {
            continue;
        }
        let _filename = file.to_string_lossy().to_string();
        let transpile_start = std::time::Instant::now();
        let transpiled = tstl_rs::transpiler::transpile_file_in_project(
            source, file, &options, &project, &root_dir,
        );
        perf.add_duration("transpile", transpile_start.elapsed());
        match transpiled {
            Ok(result) => {
                let emit_start = std::time::Instant::now();
                let out_path = output_path(
                    file,
                    &root_dir,
                    &emit_base,
                    options.extension.as_deref(),
                );
                if let Some(parent) = out_path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                if let Err(e) = std::fs::write(&out_path, result.code) {
                    eprintln!("error: cannot write {}: {e}", out_path.display());
                    had_error = true;
                } else {
                    emitted_files.push(out_path);
                }
                perf.add_duration("emit", emit_start.elapsed());
                used_lualib_features.extend(result.lualib_features);
            }
            Err(e) => {
                eprintln!("error: {e}");
                had_error = true;
            }
        }
    }

    if !used_lualib_features.is_empty()
        && matches!(
            options.lua_lib_import,
            LuaLibImportKind::Require | LuaLibImportKind::RequireMinimal
        )
    {
        let emit_start = std::time::Instant::now();
        let dir = options
            .out_dir
            .clone()
            .unwrap_or_else(|| emit_base.clone());
        let _ = std::fs::create_dir_all(&dir);
        let bundle = match options.lua_lib_import {
            LuaLibImportKind::RequireMinimal => {
                let features: Vec<String> = used_lualib_features.into_iter().collect();
                LuaLib::minimal_bundle_source(options.lua_target, &features)
            }
            _ => LuaLib::bundle_source(options.lua_target).to_string(),
        };
        let bundle_path = dir.join("lualib_bundle.lua");
        if let Err(e) = std::fs::write(&bundle_path, bundle) {
            eprintln!("error: cannot write {}: {e}", bundle_path.display());
            had_error = true;
        } else {
            emitted_files.push(bundle_path);
        }
        perf.add_duration("emit", emit_start.elapsed());
    }

    perf.report();

    for file in &emitted_files {
        println!("{}", file.display());
    }

    if had_error {
        std::process::exit(1);
    }
}

struct Performance {
    enabled: bool,
    durations: Vec<(String, f64)>,
}

impl Performance {
    fn new(enabled: bool) -> Self {
        Self {
            enabled,
            durations: Vec::new(),
        }
    }

    fn add_duration(&mut self, name: &str, duration: std::time::Duration) {
        if !self.enabled {
            return;
        }
        let ms = duration.as_secs_f64() * 1000.0;
        if let Some((_, total)) = self.durations.iter_mut().find(|(n, _)| n == name) {
            *total += ms;
        } else {
            self.durations.push((name.to_string(), ms));
        }
    }

    fn report(&self) {
        if !self.enabled {
            return;
        }
        println!("Performance measurements: ");
        let mut total = 0.0;
        for (name, duration) in &self.durations {
            println!("  {name}: {duration:.2}ms");
            total += duration;
        }
        println!("Total: {total:.2}ms");
    }
}

fn find_tsconfig(start: &std::path::Path) -> Option<std::path::PathBuf> {
    let mut dir = Some(start);
    while let Some(current) = dir {
        let candidate = current.join("tsconfig.json");
        if candidate.is_file() {
            return Some(candidate);
        }
        dir = current.parent();
    }
    None
}

fn output_path(
    input: &std::path::Path,
    root_dir: &std::path::Path,
    out_dir: &std::path::Path,
    extension: Option<&str>,
) -> std::path::PathBuf {
    let rel = input
        .strip_prefix(root_dir)
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|_| std::path::PathBuf::from(input.file_name().unwrap_or_default()));
    let mut parts: Vec<String> = Vec::new();
    for comp in rel.components() {
        if let std::path::Component::Normal(s) = comp {
            parts.push(s.to_string_lossy().to_string());
        }
    }
    if parts.is_empty() {
        parts.push("output".to_string());
    }
    let last = parts.len() - 1;
    let stripped = trim_source_extension(&parts[last]).to_string();
    parts[last] = stripped;
    for part in &mut parts {
        *part = part.replace('.', "_");
    }
    let ext_raw = extension.unwrap_or("lua").trim();
    let ext = ext_raw.strip_prefix('.').unwrap_or(ext_raw);
    let ext = if ext.is_empty() { "lua" } else { ext };
    parts[last] = format!("{}.{}", parts[last], ext);
    let mut out = out_dir.to_path_buf();
    for part in parts {
        out.push(part);
    }
    out
}

fn trim_source_extension(name: &str) -> &str {
    for ext in [".d.ts", ".tsx", ".ts", ".mts", ".cts"] {
        if let Some(stripped) = name.strip_suffix(ext) {
            return stripped;
        }
    }
    name
}

fn common_parent(files: &[std::path::PathBuf]) -> std::path::PathBuf {
    let mut iter = files
        .iter()
        .filter_map(|f| f.parent().map(|p| p.to_path_buf()));
    let Some(first) = iter.next() else {
        return std::path::PathBuf::from(".");
    };
    let mut common: Vec<_> = first.components().collect();
    for parent in iter {
        let comps: Vec<_> = parent.components().collect();
        let n = common
            .iter()
            .zip(comps.iter())
            .take_while(|(a, b)| a == b)
            .count();
        common.truncate(n);
    }
    common.iter().collect()
}

fn collect_ts_files(
    dir: &std::path::Path,
    options: &CompilerOptions,
    out: &mut Vec<std::path::PathBuf>,
) {
    let out_dir_canon = options.out_dir.as_ref().and_then(|d| d.canonicalize().ok());
    for entry in walkdir::WalkDir::new(dir)
        .into_iter()
        .filter_map(|e| e.ok())
    {
        let path = entry.path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if entry.file_type().is_dir() {
            if name == "node_modules" || name == "target" || name.starts_with('.') {
                // Skip directories, but WalkDir filters are simpler in filter_entry.
            }
            continue;
        }
        if path.components().any(|c| {
            let s = c.as_os_str().to_string_lossy();
            s == "node_modules" || s == "target" || s == ".git"
        }) {
            continue;
        }
        if let Some(outd) = &out_dir_canon {
            if let Ok(p) = path.canonicalize() {
                if p.starts_with(outd) {
                    continue;
                }
            }
        }
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        if matches!(ext, "ts" | "tsx" | "mts" | "cts") {
            out.push(path.to_path_buf());
        }
    }
}

fn strip_json_comments(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    let mut in_string = false;
    let mut escaped = false;
    while i < chars.len() {
        let c = chars[i];
        if in_string {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        if c == '"' {
            in_string = true;
            out.push(c);
            i += 1;
            continue;
        }
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i += 2;
            continue;
        }
        out.push(c);
        i += 1;
    }
    // Remove trailing commas.
    let mut result = String::new();
    let chars: Vec<char> = out.chars().collect();
    let mut i = 0;
    let mut in_string = false;
    let mut escaped = false;
    while i < chars.len() {
        let c = chars[i];
        if in_string {
            result.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        if c == '"' {
            in_string = true;
            result.push(c);
            i += 1;
            continue;
        }
        if c == ',' {
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            if j < chars.len() && (chars[j] == '}' || chars[j] == ']') {
                i += 1;
                continue;
            }
        }
        result.push(c);
        i += 1;
    }
    result
}

fn collect_tsconfig_chain(
    path: &std::path::Path,
    chain: &mut Vec<(std::path::PathBuf, serde_json::Value)>,
    stack: &mut std::collections::HashSet<std::path::PathBuf>,
) -> Result<(), String> {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| std::path::PathBuf::from("."))
            .join(path)
    };
    let key = std::fs::canonicalize(&abs).unwrap_or_else(|_| abs.clone());
    if stack.contains(&key) {
        return Err(format!("Circular tsconfig extends at {}", abs.display()));
    }
    stack.insert(key.clone());
    let content =
        std::fs::read_to_string(&abs).map_err(|e| format!("cannot read {}: {e}", abs.display()))?;
    let content = content.trim_start_matches('\u{feff}');
    let cleaned = strip_json_comments(content);
    let value: serde_json::Value = serde_json::from_str(&cleaned)
        .map_err(|e| format!("invalid tsconfig {}: {e}", abs.display()))?;
    let dir = abs
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from("."));

    if let Some(ext) = value.get("extends") {
        let mut list: Vec<String> = Vec::new();
        if let Some(s) = ext.as_str() {
            list.push(s.to_string());
        } else if let Some(arr) = ext.as_array() {
            for item in arr {
                if let Some(s) = item.as_str() {
                    list.push(s.to_string());
                }
            }
        }
        for ext_spec in list {
            let parent_path = resolve_extends_spec(&ext_spec, &dir)?;
            collect_tsconfig_chain(&parent_path, chain, stack)?;
        }
    }
    stack.remove(&key);
    chain.push((dir, value));
    Ok(())
}

fn resolve_extends_spec(
    spec: &str,
    from_dir: &std::path::Path,
) -> Result<std::path::PathBuf, String> {
    let try_candidates = |base: &std::path::Path| -> Option<std::path::PathBuf> {
        let mut candidates = vec![base.to_path_buf()];
        if base.extension().is_none() {
            let mut os = base.as_os_str().to_os_string();
            os.push(".json");
            candidates.push(std::path::PathBuf::from(os));
        }
        candidates.push(base.join("tsconfig.json"));
        if base.is_dir() {
            let pkg = base.join("package.json");
            if let Ok(text) = std::fs::read_to_string(&pkg) {
                if let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) {
                    if let Some(tsconfig) = json.get("tsconfig").and_then(|v| v.as_str()) {
                        let target = base.join(tsconfig);
                        candidates.insert(0, target.clone());
                        if target.extension().is_none() {
                            let mut os = target.as_os_str().to_os_string();
                            os.push(".json");
                            candidates.insert(0, std::path::PathBuf::from(os));
                        }
                    }
                }
            }
        }
        for c in candidates {
            if c.is_file() {
                return Some(std::fs::canonicalize(&c).unwrap_or(c));
            }
        }
        None
    };
    if spec.starts_with('.') || spec.starts_with('/') || spec.starts_with('\\') {
        let base = if std::path::Path::new(spec).is_absolute() {
            std::path::PathBuf::from(spec)
        } else {
            from_dir.join(spec)
        };
        if let Some(p) = try_candidates(&base) {
            return Ok(p);
        }
        return Err(format!(
            "Cannot resolve extended tsconfig '{}' from {}",
            spec,
            from_dir.display()
        ));
    }
    // Bare specifier: search node_modules upward.
    let mut cur = Some(from_dir.to_path_buf());
    while let Some(dir) = cur {
        let base = dir.join("node_modules").join(spec);
        if let Some(p) = try_candidates(&base) {
            return Ok(p);
        }
        // package.json "tsconfig" field or default tsconfig.json handled above.
        cur = dir.parent().map(|p| p.to_path_buf());
    }
    Err(format!(
        "Cannot resolve extended tsconfig '{}' from {}",
        spec,
        from_dir.display()
    ))
}

fn resolve_path_option(dir: &std::path::Path, value: &str) -> std::path::PathBuf {
    let p = std::path::Path::new(value);
    let joined = if p.is_absolute() {
        p.to_path_buf()
    } else {
        dir.join(p)
    };
    std::path::PathBuf::from(normalize_path_like(&joined))
}

fn apply_compiler_options(
    dir: &std::path::Path,
    value: &serde_json::Value,
    options: &mut CompilerOptions,
) {
    if let Some(co) = value.get("compilerOptions").and_then(|v| v.as_object()) {
        apply_options_object(dir, co, options);
    }
}

fn apply_tstl_options(
    dir: &std::path::Path,
    value: &serde_json::Value,
    options: &mut CompilerOptions,
) {
    if let Some(tstl) = value.get("tstl").and_then(|v| v.as_object()) {
        apply_options_object(dir, tstl, options);
    }
    // Older TSTL configs placed these keys at the root of tsconfig.json.
    if let Some(root) = value.as_object() {
        apply_options_object(dir, root, options);
    }
}

fn apply_options_object(
    dir: &std::path::Path,
    co: &serde_json::Map<String, serde_json::Value>,
    options: &mut CompilerOptions,
) {
    if let Some(s) = co.get("luaTarget").and_then(|v| v.as_str()) {
        if let Some(t) = LuaTarget::parse(s) {
            options.lua_target = t;
        }
    }
    if let Some(s) = co.get("luaLibImport").and_then(|v| v.as_str()) {
        if let Some(k) = LuaLibImportKind::parse(s) {
            options.lua_lib_import = k;
        }
    }
    if let Some(s) = co.get("module").and_then(|v| v.as_str()) {
        options.module = match s.to_ascii_lowercase().as_str() {
            "commonjs" => tstl_rs::config::ModuleKind::CommonJs,
            "esnext" | "es2020" | "es2015" | "nodenext" => tstl_rs::config::ModuleKind::EsNext,
            _ => tstl_rs::config::ModuleKind::None,
        };
    }
    if let Some(s) = co.get("extension").and_then(|v| v.as_str()) {
        options.extension = Some(s.to_string());
    }
    let bool_fields: &[(&str, fn(&mut CompilerOptions, bool))] = &[
        ("noHeader", |o, v| o.no_header = v),
        ("strict", |o, v| o.strict = v),
        ("noImplicitSelf", |o, v| o.no_implicit_self = v),
        ("preserveConstEnums", |o, v| o.preserve_const_enums = v),
        ("removeComments", |o, v| o.remove_comments = v),
        ("noImplicitGlobalVariables", |o, v| {
            o.no_implicit_global_variables = v
        }),
        ("experimentalDecorators", |o, v| {
            o.experimental_decorators = v
        }),
        ("sourceMap", |o, v| o.source_map = v),
        ("inlineSourceMap", |o, v| o.inline_source_map = v),
        ("sourceMapTraceback", |o, v| o.source_map_traceback = v),
        ("declaration", |o, v| o.declaration = v),
        ("noResolution", |o, v| o.no_resolution = v),
        ("lua51AllowTryCatchInAsyncAwait", |o, v| {
            o.lua51_allow_try_catch_in_async_await = v
        }),
        ("measurePerformance", |o, v| o.measure_performance = v),
    ];
    for (key, setter) in bool_fields {
        if let Some(b) = co.get(*key).and_then(|v| v.as_bool()) {
            setter(options, b);
        }
    }
    if let Some(s) = co.get("sourceRoot").and_then(|v| v.as_str()) {
        options.source_root = Some(s.to_string());
    }
    if let Some(s) = co.get("outDir").and_then(|v| v.as_str()) {
        options.out_dir = Some(resolve_path_option(dir, s));
    }
    if let Some(s) = co.get("rootDir").and_then(|v| v.as_str()) {
        options.root_dir = Some(resolve_path_option(dir, s));
    }
    if let Some(s) = co.get("baseUrl").and_then(|v| v.as_str()) {
        options.base_url = Some(resolve_path_option(dir, s));
    }
    if let Some(s) = co.get("luaBundle").and_then(|v| v.as_str()) {
        options.lua_bundle = Some(resolve_path_option(dir, s));
    }
    if let Some(s) = co.get("luaBundleEntry").and_then(|v| v.as_str()) {
        options.lua_bundle_entry = Some(resolve_path_option(dir, s));
    }
    if let Some(arr) = co.get("noResolvePaths").and_then(|v| v.as_array()) {
        options.no_resolve_paths = arr
            .iter()
            .filter_map(|x| x.as_str().map(|s| s.to_string()))
            .collect();
    }
    if let Some(obj) = co.get("paths").and_then(|v| v.as_object()) {
        options.paths.clear();
        for (k, v) in obj {
            if let Some(arr) = v.as_array() {
                options.paths.insert(
                    k.clone(),
                    arr.iter()
                        .filter_map(|x| x.as_str().map(|s| s.to_string()))
                        .collect(),
                );
            }
        }
    }
}

fn load_tsconfig(
    path: &std::path::Path,
    options: &mut CompilerOptions,
    files: &mut Vec<std::path::PathBuf>,
) -> Result<std::path::PathBuf, String> {
    let entry = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| std::path::PathBuf::from("."))
            .join(path)
    };
    let entry = std::path::PathBuf::from(normalize_path_like(&entry));
    let entry_dir = entry
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    let mut chain = Vec::new();
    let mut stack = std::collections::HashSet::new();
    collect_tsconfig_chain(&entry, &mut chain, &mut stack)?;

    let mut files_field: Option<(Vec<String>, std::path::PathBuf)> = None;
    let mut include_field: Option<(Vec<String>, std::path::PathBuf)> = None;
    let mut exclude_field: Option<(Vec<String>, std::path::PathBuf)> = None;
    let mut type_roots_field: Option<(Vec<String>, std::path::PathBuf)> = None;
    let mut types_field: Option<Vec<String>> = None;
    for (dir, value) in &chain {
        apply_compiler_options(dir, value, options);
        apply_tstl_options(dir, value, options);
        if let Some(arr) = value.get("files").and_then(|v| v.as_array()) {
            files_field = Some((
                arr.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect(),
                dir.clone(),
            ));
        }
        if let Some(arr) = value.get("include").and_then(|v| v.as_array()) {
            include_field = Some((
                arr.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect(),
                dir.clone(),
            ));
        }
        if let Some(arr) = value.get("exclude").and_then(|v| v.as_array()) {
            exclude_field = Some((
                arr.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect(),
                dir.clone(),
            ));
        }
        if let Some(obj) = value.get("compilerOptions").and_then(|v| v.as_object()) {
            if let Some(arr) = obj.get("typeRoots").and_then(|v| v.as_array()) {
                type_roots_field = Some((
                    arr.iter()
                        .filter_map(|x| x.as_str().map(|s| s.to_string()))
                        .collect(),
                    dir.clone(),
                ));
            }
            if let Some(arr) = obj.get("types").and_then(|v| v.as_array()) {
                types_field = Some(
                    arr.iter()
                        .filter_map(|x| x.as_str().map(|s| s.to_string()))
                        .collect(),
                );
            }
        }
    }

    let mut collected: Vec<std::path::PathBuf> = Vec::new();
    if let Some((items, dir)) = files_field {
        for item in items {
            let p = resolve_path_option(&dir, &item);
            if !p.is_file() {
                return Err(format!("File '{}' not found.", p.display()));
            }
            collected.push(p);
        }
    } else {
        let (include, inc_base) =
            include_field.unwrap_or_else(|| (vec!["**/*".to_string()], entry_dir.clone()));
        let (mut exclude, exc_base) =
            exclude_field.unwrap_or_else(|| (Vec::new(), entry_dir.clone()));
        for pat in ["node_modules", "bower_components", "jspm_packages"] {
            exclude.push(pat.to_string());
        }
        let mut exclude_abs: Vec<String> =
            exclude.iter().map(|p| abs_pattern(p, &exc_base)).collect();
        if let Some(out) = &options.out_dir {
            let out_abs = if out.is_absolute() {
                out.clone()
            } else {
                std::env::current_dir()
                    .unwrap_or_else(|_| std::path::PathBuf::from("."))
                    .join(out)
            };
            let mut pat = normalize_path_like(&out_abs);
            if !pat.ends_with('/') {
                pat.push('/');
            }
            pat.push_str("**/*");
            exclude_abs.push(pat);
        }
        collect_with_abs_patterns(&include, &inc_base, &exclude_abs, &mut collected);
        collected.sort();
    }
    // Declaration packages listed in compilerOptions.types / typeRoots.
    let mut type_roots: Vec<std::path::PathBuf> = Vec::new();
    if let Some((roots, dir)) = &type_roots_field {
        for root in roots {
            type_roots.push(resolve_path_option(dir, root));
        }
    } else if types_field.is_some() {
        // TypeScript's default: node_modules/@types, walking up from the config.
        let mut cur = Some(entry_dir.as_path());
        while let Some(dir) = cur {
            let candidate = dir.join("node_modules").join("@types");
            if candidate.is_dir() {
                type_roots.push(candidate);
                break;
            }
            cur = dir.parent();
        }
    }
    let mut extra_decls: Vec<std::path::PathBuf> = Vec::new();
    if let Some(types) = &types_field {
        for name in types {
            for root in &type_roots {
                if let Some(found) = resolve_types_package(root, name) {
                    extra_decls.push(found);
                }
            }
        }
    } else if !type_roots.is_empty() {
        for root in &type_roots {
            if let Ok(entries) = std::fs::read_dir(root) {
                for entry in entries.filter_map(|e| e.ok()) {
                    let path = entry.path();
                    if path.is_dir() {
                        if let Some(found) = resolve_types_package(root, &entry.file_name().to_string_lossy()) {
                            extra_decls.push(found);
                        }
                    } else if path.extension().and_then(|e| e.to_str()) == Some("ts")
                        && entry.file_name().to_string_lossy().ends_with(".d.ts")
                    {
                        extra_decls.push(path);
                    }
                }
            }
        }
    }
    collected.extend(extra_decls);
    let mut seen = std::collections::HashSet::new();
    for f in collected {
        let norm = normalize_path_like(&f);
        if seen.insert(norm) {
            files.push(f);
        }
    }
    Ok(entry_dir)
}

fn resolve_types_package(
    root: &std::path::Path,
    name: &str,
) -> Option<std::path::PathBuf> {
    let dir = root.join(name);
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    if dir.is_dir() {
        candidates.push(dir.join("index.d.ts"));
        let pkg_json = dir.join("package.json");
        if let Ok(text) = std::fs::read_to_string(&pkg_json) {
            if let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) {
                if let Some(types) = json
                    .get("types")
                    .or_else(|| json.get("typings"))
                    .and_then(|v| v.as_str())
                {
                    candidates.insert(0, dir.join(types));
                }
            }
        }
    }
    let flat = root.join(format!("{name}.d.ts"));
    candidates.push(flat);
    for candidate in candidates {
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn extract_reference_paths(source: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in source.lines() {
        let trimmed = line.trim_start();
        let Some(rest) = trimmed.strip_prefix("///") else {
            continue;
        };
        let rest = rest.trim_start();
        let Some(rest) = rest.strip_prefix("<reference") else {
            continue;
        };
        if !rest.trim_end().ends_with("/>") {
            continue;
        }
        let Some(attr_pos) = rest.find("path") else {
            continue;
        };
        let after_path = rest[attr_pos + 4..].trim_start();
        let Some(after_eq) = after_path.strip_prefix('=') else {
            continue;
        };
        let after_eq = after_eq.trim_start();
        let Some(quote) = after_eq.chars().next() else {
            continue;
        };
        if quote != '"' && quote != '\'' {
            continue;
        }
        if let Some(end) = after_eq[1..].find(quote) {
            out.push(after_eq[1..1 + end].to_string());
        }
    }
    out
}

fn is_source_extension(path: &std::path::Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some("ts" | "tsx" | "mts" | "cts")
    )
}

fn abs_pattern(pattern: &str, base: &std::path::Path) -> String {
    let pattern = pattern.trim();
    let raw_path = std::path::Path::new(pattern);
    let resolved = if raw_path.is_absolute() {
        raw_path.to_path_buf()
    } else {
        base.join(raw_path)
    };
    let mut s = normalize_path_like(&resolved);
    if !pattern.contains('*') && !pattern.contains('?') && resolved.is_dir() {
        if !s.ends_with('/') {
            s.push('/');
        }
        s.push_str("**/*");
    }
    s
}

fn collect_with_abs_patterns(
    include: &[String],
    include_base: &std::path::Path,
    exclude_abs: &[String],
    out: &mut Vec<std::path::PathBuf>,
) {
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let include_abs: Vec<String> = include
        .iter()
        .map(|p| abs_pattern(p, include_base))
        .collect();
    for pat in &include_abs {
        let wildcard_pos = pat.find(['*', '?']);
        if wildcard_pos.is_none() {
            let p = std::path::PathBuf::from(pat);
            if p.is_file() && is_source_extension(&p) {
                let abs = normalize_path_like(&p);
                if !exclude_abs.iter().any(|ex| ex == &abs) && seen.insert(abs) {
                    out.push(p);
                }
            }
            continue;
        }
        let cut = wildcard_pos.unwrap();
        let prefix = &pat[..cut];
        let root = if let Some(idx) = prefix.rfind('/') {
            if idx == 0 {
                "/".to_string()
            } else {
                prefix[..idx].to_string()
            }
        } else {
            ".".to_string()
        };
        let root_path = std::path::PathBuf::from(&root);
        if !root_path.exists() {
            continue;
        }
        for entry in walkdir::WalkDir::new(&root_path)
            .into_iter()
            .filter_entry(|e| {
                if e.file_type().is_dir() {
                    let name = e.file_name().to_string_lossy();
                    if name == "node_modules" || name == ".git" || name == "target" {
                        return false;
                    }
                }
                true
            })
            .filter_map(|e| e.ok())
        {
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.path();
            if !is_source_extension(path) {
                continue;
            }
            let abs = normalize_path_like(path);
            let included = include_abs
                .iter()
                .any(|p| tstl_rs::config::glob_match(p, &abs));
            if !included {
                continue;
            }
            let excluded = exclude_abs.iter().any(|ex| {
                tstl_rs::config::glob_match(ex, &abs)
                    || abs.starts_with(&format!("{ex}/"))
                    || abs == *ex
            });
            if excluded {
                continue;
            }
            if seen.insert(abs) {
                out.push(path.to_path_buf());
            }
        }
    }
}
