//! A Rust implementation of TypeScriptToLua (TSTL): a TypeScript to Lua transpiler.

pub mod config;
pub mod lua_ast;
pub mod lualib;
pub mod printer;
pub mod transform;
pub mod transpiler;

pub use config::{CompilerOptions, LuaLibImportKind, LuaTarget};
pub use transpiler::{transpile_source, TranspileResult};
