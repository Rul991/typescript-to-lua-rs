# tstl-rs

![tstl-rs: TypeScript to Lua transpiler in Rust](assets/social-preview.png)

A TypeScript to Lua transpiler written in Rust. It compiles TypeScript and
JavaScript straight to Lua, so neither Node.js nor the TypeScript compiler is
needed to build or run it. It is an independent implementation of
[TypeScriptToLua](https://github.com/TypeScriptToLua/TypeScriptToLua) built on
the [`oxc`](https://oxc.rs/) parser, with its own transformer and Lua
pretty-printer.

- **No Node.js in the loop.** The parser, transformer, printer and Lua standard
  library are compiled into one binary (`tstl`). The same pipeline is available
  as the `tstl_rs` Rust library.
- **Four `luaLibImport` modes.** `require` and `require-minimal` write a
  `lualib_bundle.lua` to the output directory; `require-minimal` keeps only the
  features your project uses and their dependencies. `inline` embeds the needed
  helpers in each generated file, and `none` emits no lualib.
- **Lua targets from 5.0 to Luau.** `universal`, `5.0`, `5.1`, `5.2`, `5.3`,
  `5.4`, `5.5`, `JIT` and `Luau` are supported. A small `Bitwise` helper covers
  32-bit operations on Lua 5.1 and LuaJIT.
- **Runtime-tested output.** `tests/runtime.rs` transpiles TypeScript scenarios
  and runs the generated Lua with a local `lua`, `lua5.4`, `lua5.3` or `luajit`
  when one is installed.

```ts
enum Color { Red, Green, Blue }

function double(x: number): number {
  return x * 2;
}

console.log(`${Color[Color.Blue]} = ${double(Color.Blue)}`); //=> Blue = 4
```

## Contents

- [What is supported](#what-is-supported)
- [Getting started](#getting-started)
- [Examples](#examples)
- [Command line](#command-line)
- [Configuration](#configuration)
- [Library usage](#library-usage)
- [Tests](#tests)
- [Repository layout](#repository-layout)
- [Known limitations](#known-limitations)
- [Status](#status)
- [License](#license)

## What is supported

- TypeScript and JavaScript syntax: `let`/`const`, closures, function hoisting,
  mutual recursion, arrow functions, `this`/`self` handling, `this: void`,
  `@noSelf`, `@noSelfInFile` and `@customName`.
- Classes: inheritance, `super`, constructors, parameter properties, fields
  (including classes without an explicit constructor), static fields and blocks,
  getters and setters, and private `#fields`.
- Destructuring, default values, rest and spread, optional chaining, nullish
  coalescing, logical and compound assignments.
- Control flow: `for`, `while`, `do-while`, `for-of`, `for-in`, `switch`,
  `break` and `continue`, including loops inside `try/catch/finally`.
- `try/catch/finally`, `throw` and early returns from `try` blocks.
- Template strings, tagged templates, `typeof`, `in`, `instanceof`, `delete`.
- `async`/`await`, `Promise`, generators, `yield` and `yield*`.
- `enum`/`const enum`, namespaces (nested and merged), type-only constructs.
- ES modules: `import`/`export`, default and re-exports, `export *`, `export =`,
  `import = require`, removal of type-only imports and path rewriting.
- Ambient declarations, `.d.ts` files, `declare module "..."` and global ambient
  functions.
- Standard and legacy decorators (`experimentalDecorators`).
- Language extensions: `$range`, `$multi`, `LuaMultiReturn`, `$vararg`, Lua
  table helpers (`LuaTableGet`, `LuaTableSet`, `LuaTableHas`, `LuaTableDelete`,
  `LuaTableAddKey`, `LuaTableIsEmpty` and their methods) and operator helpers
  (`LuaAddition`, `LuaConcat`, `LuaLength`, and others).

The Lua standard library (`lualib`) is embedded in the binary. It covers
strings, arrays, objects, numbers, math, console, `Promise`, `Map`, `Set`,
`WeakMap`, `WeakSet`, `Symbol`, `parseInt`, `parseFloat` and related APIs.

## Getting started

You need a Rust toolchain with Cargo. Build the release binary from the
repository root:

```bash
cargo build --release
./target/release/tstl --help
```

`cargo install --path .` builds and installs `tstl` into Cargo's bin directory
instead.

Compile a single file and run the result with a Lua interpreter:

```bash
./target/release/tstl --noHeader --luaLibImport inline greet.ts
lua greet.lua
```

For a project, point the CLI at a `tsconfig.json`:

```bash
./target/release/tstl -p tsconfig.json
```

When `-p` is omitted, `tstl` looks for the nearest `tsconfig.json`: starting
from the current directory when no input files are given, or from the common
parent of the input files when files are passed explicitly. With explicit
files, only those files are compiled, but options and ambient `.d.ts`
declarations still come from that config. If no `tsconfig.json` exists at all,
`tstl` collects every `.ts`, `.tsx`, `.mts` and `.cts` file under the current
directory, skipping `node_modules`, `target` and `.git`.

## Examples

The [`examples/`](examples/) directory holds small runnable projects, from a
hello world to a multi-file `tsconfig.json` setup. Build the CLI and run all of
them with your local Lua interpreter:

```bash
./examples/run.sh
```

See [`examples/README.md`](examples/README.md) for the full list and commands
for running a single example.

## Command line

`tstl` accepts the kebab-case flags printed by `--help` and the camelCase
spellings used by the original `tstl` as aliases:

```
-p, --project [<PATH>]
--out-dir, --outDir <DIR>
--root-dir, --rootDir <DIR>
--lua-target, --luaTarget <universal|5.0|5.1|5.2|5.3|5.4|5.5|JIT|Luau>
--lua-lib-import, --luaLibImport <require|require-minimal|inline|none>
--no-header, --noHeader
--no-implicit-self, --noImplicitSelf
--preserve-const-enums, --preserveConstEnums
--strict
--experimental-decorators, --experimentalDecorators
--no-implicit-global-variables, --noImplicitGlobalVariables
--remove-comments, --removeComments
--no-resolve-paths, --noResolvePaths <a,b>
--base-url, --baseUrl <DIR>
--measure-performance, --measurePerformance
```

`-p` on its own reads `tsconfig.json` from the current directory. Given a
directory, it looks for `tsconfig.json` inside that directory; given a file, it
uses that file directly.

Projects get a cross-file export index, so types, `this: void`, `customName`
and ambient modules are visible across files. Whenever lualib features are used
with `require` or `require-minimal`, `lualib_bundle.lua` is written to the
output directory.

With `--measure-performance` (or `measurePerformance` in the config), the CLI
prints how long the `createProgram`, `transpile` and `emit` phases took.

## Configuration

`tsconfig.json` supports `extends`, `files`, `include` and `exclude` with
globs, plus comments and trailing commas. `tstl` reads options from both
`compilerOptions` and a `tstl` section:

```json
{
  "compilerOptions": {
    "outDir": "out",
    "rootDir": "src"
  },
  "tstl": {
    "luaTarget": "5.4",
    "luaLibImport": "require-minimal",
    "noHeader": true
  }
}
```

Recognized keys include `outDir`, `rootDir`, `baseUrl`, `paths`,
`noResolvePaths`, `luaTarget`, `luaLibImport`, `luaBundle`, `luaBundleEntry`,
`strict`, `noHeader`, `noImplicitSelf`, `preserveConstEnums`, `removeComments`,
`noImplicitGlobalVariables`, `experimentalDecorators`,
`lua51AllowTryCatchInAsyncAwait`, `sourceMap`, `inlineSourceMap`,
`sourceMapTraceback` and `measurePerformance`. The CLI parses the source map
options, but does not generate source maps yet. Older TSTL configs that keep
these keys at the root of `tsconfig.json` still work.

## Library usage

```rust
use tstl_rs::{transpile_source, CompilerOptions, LuaLibImportKind};

let options = CompilerOptions {
    no_header: true,
    lua_lib_import: LuaLibImportKind::Inline,
    ..Default::default()
};
let result = transpile_source("console.log('hello' + 1);", "main.ts", &options)?;
println!("{}", result.code);
```

## Tests

```bash
cargo test
```

`tests/runtime.rs` transpiles TypeScript scenarios and executes the generated
Lua when an interpreter is available. The interpreter lookup tries `lua`,
`lua5.4`, `lua5.3` and `luajit` in that order; if none is found, the runtime
tests skip execution. The suite also runs the CLI against a `tsconfig.json`
project covering `extends`, `paths`, `include`/`exclude`, ambient modules,
`customName` and `this: void`.

## Repository layout

```
assets/           social preview image for GitHub
build.rs          embeds runtime/lualib into the binary
src/
  main.rs         CLI and tsconfig loading
  lib.rs          public library API
  config.rs       CompilerOptions, LuaTarget, glob and path helpers
  transpiler.rs   parsing, cross-file index, result assembly
  lua_ast.rs      Lua AST
  printer.rs      Lua pretty-printer
  lualib.rs       embedded lualib (require, require-minimal, inline)
  transform/
    mod.rs        context, types, scopes, annotations
    stmt.rs       statements, functions, control flow, try/async/generators
    expr.rs       expressions, optional chaining, assignments
    decls.rs      classes, enums, namespaces, modules
    builtins.rs   standard library and language extensions
    scan.rs       value identifier collection for import pruning
runtime/lualib/   Lua lualib files (from TypeScriptToLua, MIT)
examples/         runnable TypeScript examples and a runner script
tests/runtime.rs  runtime and CLI integration tests
```

## Known limitations

- There is no full TypeScript type checker. Types are used heuristically for
  `+`, string and array methods, callback parameters, `this: void`, and similar
  cases.
- Source maps, declaration emit, watch mode, plugins/transformers and the
  `luaBundle` bundler are not implemented.
- JSX is not supported.
- `var` and some rarer TypeScript constructs (such as labels) are not as
  complete as in TypeScriptToLua. Some extensions, including `LuaIterable` and
  `LuaAdditionMethod`, are only partially supported.
- Key order in `pairs` and `Object.keys` depends on the Lua implementation.

## Status

The code and documentation were written with substantial help from DeepSeek and
then reviewed and adjusted by the maintainer. If you find a bug, open an issue or
send a patch.

## License

MIT. Files under `runtime/lualib/` and `LICENSE` come from TypeScriptToLua
(Copyright (c) TypeScriptToLua Contributors) under the MIT license.
`runtime/lualib/universal/Bitwise.lua` and its bundle entries are additions of
this port. See `NOTICE` for details.
