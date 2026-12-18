# Examples

Small TypeScript programs that compile to Lua with `tstl` and run under a
regular Lua interpreter. Every example has its own `tsconfig.json`, so you can
read one on its own and copy the setup.

## Prerequisites

- A Rust toolchain, used to build `tstl`.
- One Lua interpreter: `lua`, `lua5.4`, `lua5.3` or `luajit`.

The examples use the default `universal` Lua target and `require-minimal`
lualib imports. Generated files go to `examples/<name>/out/` and are ignored
by git.

## Running all examples

From the repository root:

```bash
./examples/run.sh
```

The script builds the release binary, transpiles each example and runs
`main.lua` from inside the output directory. Running from there lets Lua find
the generated modules with `require()`, including `lualib_bundle.lua`.

## Running one example

```bash
cargo build --release
./target/release/tstl -p examples/classes/tsconfig.json
(cd examples/classes/out && lua main.lua)
```

## What each example shows

| Example | Demonstrates |
| --- | --- |
| `hello` | Functions, template strings, arrays, `for-of` loops |
| `classes` | Inheritance, `super`, parameter properties, private `#fields`, getters, static fields |
| `collections` | Array methods, `Map`, `Set`, spread, optional chaining, nullish coalescing |
| `async` | `async`/`await`, `Promise.all`, `try`/`catch` around rejected promises, generators |
| `modules` | `import`/`export` across files, with generated Lua modules loaded through `require()` |
| `project` | A multi-file project: `extends`, `include`/`exclude`, `baseUrl` with `paths` aliases, and an excluded directory that is not emitted |
