use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use tstl_rs::config::{CompilerOptions, LuaLibImportKind};
use tstl_rs::transpile_source;

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn lua_command() -> Option<&'static str> {
    for name in ["lua", "lua5.4", "lua5.3", "luajit"] {
        if Command::new(name).arg("-v").output().is_ok() {
            return Some(name);
        }
    }
    None
}

fn run_ts_with(source: &str, configure: impl FnOnce(&mut CompilerOptions)) -> Option<String> {
    let lua = lua_command()?;
    let mut options = CompilerOptions {
        no_header: true,
        lua_lib_import: LuaLibImportKind::Inline,
        ..Default::default()
    };
    configure(&mut options);
    let result = transpile_source(source, "main.ts", &options).expect("transpile failed");
    let dir = std::env::temp_dir().join(format!(
        "tstl-rs-runtime-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("main.lua");
    std::fs::write(&file, &result.code).unwrap();
    let output = Command::new(lua)
        .arg(&file)
        .current_dir(&dir)
        .output()
        .expect("failed to run Lua");
    let _ = std::fs::remove_dir_all(&dir);
    if !output.status.success() {
        panic!(
            "Lua failed: {}\n--- code ---\n{}",
            String::from_utf8_lossy(&output.stderr),
            result.code
        );
    }
    Some(String::from_utf8_lossy(&output.stdout).to_string())
}

fn run_ts(source: &str) -> String {
    match run_ts_with(source, |_| {}) {
        Some(out) => out,
        None => {
            eprintln!("skipping runtime test: no Lua interpreter found");
            String::new()
        }
    }
}

#[test]
fn core_expressions_builtins_optional_chaining() {
    let source = r#"
const arr = [1, 2, 3];
const s = "hello";
console.log(s + 5, 2 + 3, s.length, arr[0], arr.map(x => x * 2).join(","), arr.reduce((a, b) => a + b, 0));
console.log("a" + 1, 1 + "b", "x" + true, 2 * 2 * 2, 7 % 3);
const o = { a: 1, b: 2, arr: [10, 20], s: "abc", m(x: number) { return this.a + x; } };
console.log(o?.m(2), o?.arr?.[1], o?.s?.toUpperCase(), o?.arr?.length, o?.s?.length);
const nil: any = null;
let calls = 0;
function side(): any { calls++; return null; }
console.log(nil?.a, nil?.[side()], nil?.m(side()), nil?.m?.(side()), calls);
console.log(0 ?? 5, 0 || 5, false ?? "x", undefined ?? "y");
let q: any = { a: false, b: true, c: undefined };
q.a ||= "x"; q.b &&= "y"; q.c ??= "z";
console.log(q.a, q.b, q.c);
console.log([3, 1, 2].sort().join(","), [1, 2, 3].slice(1).join(","), "a-b-c".split("-").join("|"));
console.log("  Hi  ".trim().toUpperCase(), "x".repeat(3), "5".padStart(2, "0"));
const m = new Map<string, number>([["a", 1], ["b", 2]]);
m.set("c", 3);
console.log(m.get("b"), m.has("z"), m.size, [...m.keys()].join(","), [...m.entries()].map(e => e[0] + e[1]).join(","));
const st = new Set<number>([1, 2, 2, 3]); st.add(4);
console.log(st.has(2), st.size, [...st].join(","));
console.log(Object.keys(o).sort().join(","), Object.values({ x: 1, y: 2 }).sort().join(","), Object.entries({ z: 9 })[0][0]);
console.log(Math.max(1, 5, 2), Math.floor(2.9), (255).toString(16), parseInt("ff", 16), Number.isInteger(4));
console.log(5 & 3, 5 | 2, 5 ^ 1, ~5, 1 << 4, 16 >> 2, -8 >>> 1);
console.log(typeof 1, typeof "s", typeof null, typeof undefined, typeof (() => 1));
const d = { a: 1, b: { c: 2 }, arr: [3, 4] };
delete (d as any).a;
delete d.b?.c;
delete d.arr[0];
console.log(d.a, d.b.c, d.arr[1]);
"#;
    let out = run_ts(source);
    if out.is_empty() {
        return;
    }
    assert_eq!(
        out,
        "hello5\t5\t5\t1\t2,4,6\t6\n\
a1\t1b\txtrue\t8\t1\n\
3\t20\tABC\t2\t3\n\
nil\tnil\tnil\tnil\t0\n\
0\t0\tfalse\ty\n\
x\ty\tz\n\
1,2,3\t2,3\ta|b|c\n\
HI\txxx\t05\n\
2\tfalse\t3\ta,b,c\ta1,b2,c3\n\
true\t4\t1,2,3,4\n\
a,arr,b,m,s\t1,2\tz\n\
5\t2\tff\t255\ttrue\n\
1\t7\t4\t-6\t16\t4\t2147483644\n\
number\tstring\tundefined\tundefined\tfunction\n\
nil\tnil\t4\n"
    );
}

#[test]
fn classes_destructuring_control_flow_try() {
    let source = r#"
class Base {
  a = 1;
  b = this.a + 1;
  static s = 10;
  static { this.s += 5; }
  constructor(public x = 2) {}
  get sum() { return this.a + this.b + this.x; }
  set sum(v: number) { this.a = v; }
  m() { return "base" + this.sum; }
  static sm() { return this.s + 1; }
}
class Sub extends Base {
  c = 100;
  constructor(x: number) { super(x); this.b += 10; }
  m() { return super.m() + "|sub" + this.c; }
  static sm() { return super.sm() + 1; }
}
const sub = new Sub(5);
console.log(sub.a, sub.b, sub.c, sub.sum, sub.m(), Base.s, Base.sm(), Sub.sm());
sub.sum = 20;
console.log(sub.a, sub.sum);
function fact(n: number): number { return n <= 1 ? 1 : n * fact(n - 1); }
function isEven(n: number): boolean { return n === 0 ? true : isOdd(n - 1); }
function isOdd(n: number): boolean { return n === 0 ? false : isEven(n - 1); }
console.log(fact(5), isEven(10), isOdd(7));
const [x1, , x3, ...xtail] = [10, 20, 30, 40, 50];
let p = 1, q = 2; [p, q] = [q, p];
const { a: { b: [c, d = 9] } = { b: [1] }, e = 5, ...rest } = { a: { b: [2] }, u: 1, v: 2 } as any;
console.log(x1, x3, xtail.join("-"), p, q, c, d, e, rest.u, rest.v);
const out: string[] = [];
outer: {
  out.push("a");
}
for (let i = 0; i < 5; i++) {
  try {
    try {
      if (i === 1) continue;
      if (i === 3) break;
      out.push("b" + i);
    } finally { out.push("f" + i); }
  } finally { out.push("g" + i); }
}
console.log(out.join(","));
let d = 0; do { d++; if (d === 2) continue; } while (d < 3);
let w = 0, ws = 0; while (w < 4) { w++; if (w === 2) continue; ws += w; }
console.log(d, ws);
const m = new Map<string, number>([["a", 1], ["b", 2]]);
const pairs: string[] = [];
for (const [k, v] of m) { if (v === 2) continue; pairs.push(k + v); }
for (const [k, v] of m.entries()) pairs.push("e" + k + v);
console.log(pairs.join(","));
function sw(x: number): string {
  let r = "";
  switch (x) {
    case 1: r += "one";
    case 2: r += "two"; break;
    case 3: r += "three"; break;
    default: r += "other";
  }
  return r;
}
console.log(sw(1), sw(2), sw(3), sw(9));
function tryRet(x: number): string {
  try {
    if (x < 0) throw new Error("neg");
    return "ok:" + x;
  } catch (e: any) { return "err:" + e.message; }
  finally { console.log("fin", x); }
}
console.log(tryRet(1), tryRet(-1));
function finReturn() { try { return 1; } finally { return 2; } }
console.log(finReturn());
"#;
    let out = run_ts(source);
    if out.is_empty() {
        return;
    }
    assert_eq!(
        out,
        "1\t12\t100\t18\tbase18|sub100\t15\t16\t17\n\
20\t37\n\
120\ttrue\ttrue\n\
10\t30\t40-50\t2\t1\t2\t9\t5\t1\t2\n\
a,b0,f0,g0,f1,g1,b2,f2,g2,f3,g3\n\
3\t8\n\
a1,ea1,eb2\n\
onetwo\ttwo\tthree\tother\n\
fin\t1\n\
fin\t-1\n\
ok:1\terr:neg\n\
2\n"
    );
}

#[test]
fn async_generators_promises() {
    let source = r#"
async function f(x: number): Promise<number> {
  const y = await Promise.resolve(x + 1);
  return y * 2;
}
async function atry(flag: boolean): Promise<string> {
  try {
    if (flag) return "ret";
    await Promise.reject("bad");
  } catch (e) { return "caught:" + e; }
  finally { console.log("afin", flag); }
  return "end";
}
function* gen(n: number) { for (let i = 0; i < n; i++) yield i * i; return 99; }
function* inner() { yield 1; yield 2; }
function* outer() { yield 0; yield* inner(); yield 3; }
console.log("gen", [...gen(4)].join(","));
console.log("yieldstar", [...outer()].join(","));
async function main() {
  console.log("f", await f(4));
  console.log(await atry(true), await atry(false));
  for (let i = 0; i < 3; i++) {
    try {
      if (i === 1) continue;
      const v = await Promise.resolve(i * 2);
      console.log("loop", v);
    } finally { console.log("lfin", i); }
  }
}
main();
Promise.resolve(1)
  .then(x => { console.log("p1", x); return x + 1; })
  .then(x => Promise.resolve(x * 2))
  .then(x => { console.log("p2", x); throw "err" + x; })
  .catch(e => { console.log("pc", e); return 5; })
  .finally(() => console.log("pf"))
  .then(x => console.log("pd", x));
Promise.all([Promise.resolve(1), Promise.resolve(2)]).then(v => console.log("all", v.join(",")));
Promise.allSettled([Promise.resolve(1), Promise.reject("no")]).then(v => console.log("settled", v.map(x => x.status).join(",")));
Promise.race([Promise.resolve("fast"), Promise.resolve("slow")]).then(v => console.log("race", v));
Promise.any([Promise.reject("bad"), Promise.resolve("good")]).then(v => console.log("any", v));
"#;
    let out = run_ts(source);
    if out.is_empty() {
        return;
    }
    assert_eq!(
        out,
        "gen\t0,1,4,9\n\
yieldstar\t0,1,2,3\n\
f\t10\n\
afin\ttrue\n\
afin\tfalse\n\
ret\tcaught:bad\n\
loop\t0\n\
lfin\t0\n\
lfin\t1\n\
loop\t4\n\
lfin\t2\n\
p1\t1\n\
p2\t4\n\
pc\terr4\n\
pf\n\
pd\t5\n\
all\t1,2\n\
settled\tfulfilled,rejected\n\
race\tfast\n\
any\tgood\n"
    );
}

#[test]
fn decorators_and_annotations() {
    let source = r#"
function classDec(value: any, context: any) {
  console.log("classDec", context.kind, context.name);
  value.tag = "ok";
}
function methodDec(value: (...args: any[]) => any, context: any) {
  console.log("methodDec", context.kind, context.name, context.static);
  return function(this: any, ...args: any[]) {
    console.log("wrapped", context.name);
    return value.apply(this, args);
  } as any;
}
function getDec(value: () => number, context: any) {
  console.log("getDec", context.kind, context.name);
  return function(this: any) { return value.call(this) + 100; } as any;
}
function fieldDec(value: any, context: any) {
  console.log("fieldDec", context.kind, context.name, value);
}
@classDec
class C {
  @methodDec
  m(x: number) { return x * 2; }
  @methodDec
  static sm(x: number) { return x + 1; }
  @getDec
  get g() { return 7; }
  @fieldDec
  field = 5;
}
const c = new C();
console.log((C as any).tag, c.m(3), (C as any).sm(4), c.g, c.field);
"#;
    let out = run_ts(source);
    if out.is_empty() {
        return;
    }
    assert_eq!(
        out,
        "methodDec\tmethod\tm\tfalse\n\
methodDec\tmethod\tsm\ttrue\n\
getDec\tgetter\tg\n\
fieldDec\tfield\tfield\tnil\n\
classDec\tclass\tC\n\
wrapped\tm\n\
wrapped\tsm\n\
ok\t6\t5\t107\t5\n"
    );

    // Legacy experimental decorators.
    let legacy = r#"
function classDec(ctor: any) { console.log("classDec"); ctor.tag = "legacy"; }
function methodDec(target: any, key: string, desc: PropertyDescriptor) {
  console.log("methodDec", key, desc.value !== undefined);
  desc.value = function(this: any, x: number) { console.log("wrapped", key); return x * 10; };
}
function propDec(target: any, key: string) { console.log("propDec", key); }
@classDec
class L {
  @propDec
  p = 1;
  @methodDec
  m(x: number) { return x + 2; }
}
const l = new L();
console.log((L as any).tag, l.m(5), l.p);
"#;
    let Some(out) = run_ts_with(legacy, |opts| opts.experimental_decorators = true) else {
        return;
    };
    assert_eq!(
        out,
        "methodDec\tm\ttrue\n\
propDec\tp\n\
classDec\n\
wrapped\tm\n\
legacy\t50\t1\n"
    );

    // customName / noSelfInFile annotations.
    let annotated = r#"
/** @noSelfInFile */
/** @customName add2 **/
function add(a: number, b: number) { return a + b; }
class A { m(x: number) { return x * 2; } }
function sub(this: void, a: number, b: number) { return a - b; }
console.log(add(1, 2), new A().m(3), sub(5, 2));
"#;
    let options = CompilerOptions {
        no_header: true,
        lua_lib_import: LuaLibImportKind::Inline,
        ..Default::default()
    };
    let result = transpile_source(annotated, "main.ts", &options).unwrap();
    assert!(result.code.contains("function add2("));
    assert!(result.code.contains("function sub("));
    let out = run_ts(annotated);
    if !out.is_empty() {
        assert_eq!(out, "3\t6\t3\n");
    }
}

#[test]
fn language_extensions_multi_vararg_range_table() {
    let source = r#"
declare type LuaMultiReturn<T> = T;
declare const $multi: any;
declare const $vararg: string[];
declare const $range: (start: number, limit: number, step?: number) => Iterable<number>;
declare type LuaTableGet<T, K, V> = (t: T, k: K) => V;
declare type LuaTableSet<T, K, V> = (t: T, k: K, v: V) => void;
declare type LuaTableHas<T, K> = (t: T, k: K) => boolean;
declare type LuaTableDelete<T, K> = (t: T, k: K) => boolean;
declare type LuaTableIsEmpty<T> = (t: T) => boolean;
declare type LuaTableGetMethod<K, V> = (k: K) => V;
declare type LuaTableSetMethod<K, V> = (k: K, v: V) => void;
declare type LuaTableHasMethod<K> = (k: K) => boolean;
declare type LuaTableDeleteMethod<K> = (k: K) => boolean;
declare type LuaTableIsEmptyMethod = () => boolean;
declare type LuaAddition<L, R, T> = (l: L, r: R) => T;
interface Table {
  get: LuaTableGetMethod<string, number>;
  set: LuaTableSetMethod<string, number>;
  has: LuaTableHasMethod<string>;
  delete: LuaTableDeleteMethod<string>;
  isEmpty: LuaTableIsEmptyMethod;
}
declare const getTable: LuaTableGet<Record<string, number>, string, number>;
declare const setTable: LuaTableSet<Record<string, number>, string, number>;
declare const hasTable: LuaTableHas<Record<string, number>, string>;
declare const delTable: LuaTableDelete<Record<string, number>, string>;
declare const emptyTable: LuaTableIsEmpty<Record<string, number>>;
declare const add: LuaAddition<number, number, number>;

function multi(): LuaMultiReturn<[string, number]> { return $multi("foo", 5); }
function multi3(): LuaMultiReturn<[number, number, number]> { return $multi(1, 2, 3); }
function collect(...args: string[]) { return [...$vararg].join(""); }
const [a, b] = multi();
console.log(a, b);
const [x, ...rest] = multi3();
console.log(x, rest.join(","));
const arrow = () => $multi(7, 8);
const [m1, m2] = arrow();
console.log(m1, m2);
console.log(collect("A", "B", "C"));
const rr: number[] = [];
for (const i of $range(1, 5)) rr.push(i);
for (const i of $range(1, 10, 2)) { if (i === 3) continue; rr.push(i); }
for (const i of $range(3, 1, -1)) rr.push(i);
console.log(rr.join(","));
const tbl: Record<string, number> = { a: 1 };
console.log(getTable(tbl, "a"), hasTable(tbl, "a"), hasTable(tbl, "z"), emptyTable(tbl));
setTable(tbl, "b", 2);
console.log(tbl.b, delTable(tbl, "a"), hasTable(tbl, "a"));
const t2 = {} as Table;
t2.set("x", 5);
console.log(t2.get("x"), t2.has("x"), t2.isEmpty());
t2.delete("x");
console.log(t2.isEmpty());
console.log(add(2, 3));
"#;
    let out = run_ts(source);
    if out.is_empty() {
        return;
    }
    assert_eq!(
        out,
        "foo\t5\n1\t2,3\n7\t8\nABC\n1,2,3,4,5,1,5,7,9,3,2,1\n1\ttrue\tfalse\tfalse\n2\ttrue\tfalse\n5\ttrue\tfalse\ntrue\n5\n"
    );
}

#[test]
fn project_cli_tsconfig_extends_include_exclude_ambient_module() {
    let lua = match lua_command() {
        Some(l) => l,
        None => return,
    };
    let root = PathBuf::from(std::env::temp_dir()).join(format!(
        "tstl-rs-project-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("configs")).unwrap();
    std::fs::create_dir_all(root.join("src/lib")).unwrap();
    std::fs::create_dir_all(root.join("src/excluded")).unwrap();

    std::fs::write(
        root.join("configs/base.json"),
        r#"{
  // inherited config
  "compilerOptions": {
    "rootDir": "../src",
    "outDir": "../out",
    "baseUrl": "../src",
    "paths": { "@lib/*": ["lib/*"] },
    "strict": true,
    "luaTarget": "5.4",
  },
  "include": ["../src/**/*"],
  "exclude": ["../src/excluded/**"],
}"#,
    )
    .unwrap();
    std::fs::write(
        root.join("tsconfig.json"),
        r#"{ "extends": "./configs/base.json", "compilerOptions": { "noHeader": true } }"#,
    )
    .unwrap();
    std::fs::write(
        root.join("src/lib/util.ts"),
        "export const val = 20;\nexport function inc(this: void, x: number) { return x + 1; }\n",
    )
    .unwrap();
    std::fs::write(
        root.join("src/native.d.ts"),
        r#"declare module "native" {
  /** @customName nativeMul */
  export function mul(this: void, a: number, b: number): number;
}"#,
    )
    .unwrap();
    std::fs::write(
        root.join("src/main.ts"),
        r#"import { val, inc } from "@lib/util";
import { mul } from "native";
const arr = [1, 2, 3];
console.log(val, inc(val), arr.length, arr.map(x => x * 2).join(","), mul(3, 4));
"#,
    )
    .unwrap();
    std::fs::write(
        root.join("src/excluded/bad.ts"),
        "console.log(\"should not be emitted\");\n",
    )
    .unwrap();

    let bin = env!("CARGO_BIN_EXE_tstl");
    let status = Command::new(bin)
        .arg("-p")
        .arg("tsconfig.json")
        .current_dir(&root)
        .output()
        .expect("failed to run tstl binary");
    assert!(
        status.status.success(),
        "tstl failed: {}",
        String::from_utf8_lossy(&status.stderr)
    );

    assert!(root.join("out/main.lua").is_file());
    assert!(root.join("out/lib/util.lua").is_file());
    assert!(!root.join("out/excluded/bad.lua").exists());
    assert!(root.join("out/lualib_bundle.lua").is_file());
    let main_code = std::fs::read_to_string(root.join("out/main.lua")).unwrap();
    assert!(main_code.contains("require(\"lib.util\")"));
    assert!(main_code.contains("require(\"native\")"));
    assert!(main_code.contains("nativeMul"));

    // Provide the Lua implementation of the ambient module.
    std::fs::write(
        root.join("out/native.lua"),
        "return { nativeMul = function(a, b) return a * b end }\n",
    )
    .unwrap();
    let out = Command::new(lua)
        .arg("main.lua")
        .current_dir(root.join("out"))
        .output()
        .expect("failed to run lua");
    assert!(
        out.status.success(),
        "lua failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "20\t21\t3\t2,4,6\t12\n"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn this_void_ambient_members_are_static_calls() {
    let lua = match lua_command() {
        Some(l) => l,
        None => return,
    };
    let root = PathBuf::from(std::env::temp_dir()).join(format!(
        "tstl-rs-this-void-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();

    std::fs::write(
        root.join("ambient.d.ts"),
        r#"
interface NvWorld {
  load(this: void, name: string): void;
}
interface NvCamera {
  newRenderTask(this: void): number;
  tick(this: void, rt: number): number;
}
interface NvBind {
  world: NvWorld;
  camera: NvCamera;
}
declare const nvBind: NvBind;

declare namespace nsBind {
  namespace world {
    function tag(this: void, value: number): string;
  }
}
"#,
    )
    .unwrap();
    std::fs::write(
        root.join("global-module.d.ts"),
        r#"
export {};
declare global {
  interface GlobalPinger {
    ping(this: void, x: number): number;
  }
  interface GlobalBinding {
    g: GlobalPinger;
  }
  const gBind: GlobalBinding;
}
"#,
    )
    .unwrap();
    std::fs::write(
        root.join("main.ts"),
        r#"
nvBind.world.load("thief");
const rt = nvBind.camera.newRenderTask();
console.log(nvBind.camera.tick(rt));
console.log(nsBind.world.tag(7));
console.log(gBind.g.ping(8));
"#,
    )
    .unwrap();
    std::fs::write(
        root.join("tsconfig.json"),
        r#"{
  "compilerOptions": { "rootDir": ".", "outDir": "out" },
  "tstl": { "noHeader": true, "luaLibImport": "inline" },
  "include": ["main.ts", "*.d.ts"]
}"#,
    )
    .unwrap();

    let bin = env!("CARGO_BIN_EXE_tstl");
    let status = Command::new(bin)
        .arg("-p")
        .arg("tsconfig.json")
        .current_dir(&root)
        .output()
        .expect("failed to run tstl binary");
    assert!(
        status.status.success(),
        "tstl failed: {}",
        String::from_utf8_lossy(&status.stderr)
    );

    let code = std::fs::read_to_string(root.join("out/main.lua")).unwrap();
    for expected in [
        "nvBind.world.load(\"thief\")",
        "nvBind.camera.newRenderTask()",
        "nvBind.camera.tick(rt)",
        "nsBind.world.tag(7)",
        "gBind.g.ping(8)",
    ] {
        assert!(code.contains(expected), "missing `{expected}` in:\n{code}");
    }
    for bad in [
        "nvBind.world:load",
        "nvBind.camera:newRenderTask",
        "nvBind.camera:tick",
        "nsBind.world:tag",
        "gBind.g:ping",
    ] {
        assert!(!code.contains(bad), "unexpected colon call `{bad}` in:\n{code}");
    }

    let stub = r#"
nvBind = {
  world = { load = function(name) assert(name == "thief") end },
  camera = {
    newRenderTask = function() return 5 end,
    tick = function(rt) return rt * 2 end,
  },
}
nsBind = { world = { tag = function(value) return "tag=" .. value end } }
gBind = { g = { ping = function(x) return x + 1 end } }
"#;
    std::fs::write(root.join("out/run.lua"), format!("{stub}\n{code}")).unwrap();
    let out = Command::new(lua)
        .arg("run.lua")
        .current_dir(root.join("out"))
        .output()
        .expect("failed to run Lua");
    assert!(
        out.status.success(),
        "lua failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "10\ntag=7\n9\n");

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn this_void_ambient_type_shapes_and_cross_file_types() {
    let root = PathBuf::from(std::env::temp_dir()).join(format!(
        "tstl-rs-this-void-shapes-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();

    std::fs::write(
        root.join("types.ts"),
        r#"
export interface NvCamera {
  newRenderTask(this: void): number;
}
export class NvWorld {
  load(this: void, name: string): void {}
}
"#,
    )
    .unwrap();
    std::fs::write(
        root.join("globals.d.ts"),
        r#"
import type { NvCamera, NvWorld } from "./types";

declare global {
  interface NvEngine {
    keyPressed(this: void, key: number): boolean;
  }
  interface NvEngine {
    keyReleased(this: void, key: number): boolean;
  }
  namespace nvBind {
    const camera: NvCamera;
    const world: NvWorld;
    const engine: NvEngine;
    namespace input {
      function keyDown(this: void, key: number): boolean;
    }
  }
  namespace nvBind.input {
    function keyUp(this: void, key: number): boolean;
  }
  const extra: { camera: typeof nvBind.camera } & {
    ping(this: void): void;
  };
}

export {};
"#,
    )
    .unwrap();
    std::fs::write(
        root.join("main.ts"),
        r#"
const rt = nvBind.camera.newRenderTask();
nvBind.world.load("thief");
nvBind.engine.keyPressed(rt);
nvBind.engine.keyReleased(rt);
nvBind.input.keyDown(rt);
nvBind.input.keyUp(rt);
extra.camera.newRenderTask();
extra.ping();
"#,
    )
    .unwrap();
    std::fs::write(
        root.join("tsconfig.json"),
        r#"{
  "compilerOptions": { "rootDir": ".", "outDir": "out" },
  "tstl": { "noHeader": true, "luaLibImport": "none" },
  "include": ["main.ts", "types.ts", "*.d.ts"]
}"#,
    )
    .unwrap();

    let bin = env!("CARGO_BIN_EXE_tstl");
    let status = Command::new(bin)
        .arg("-p")
        .arg("tsconfig.json")
        .current_dir(&root)
        .output()
        .expect("failed to run tstl binary");
    assert!(
        status.status.success(),
        "tstl failed: {}",
        String::from_utf8_lossy(&status.stderr)
    );

    let code = std::fs::read_to_string(root.join("out/main.lua")).unwrap();
    for expected in [
        "nvBind.camera.newRenderTask()",
        "nvBind.world.load(\"thief\")",
        "nvBind.engine.keyPressed(rt)",
        "nvBind.engine.keyReleased(rt)",
        "nvBind.input.keyDown(rt)",
        "nvBind.input.keyUp(rt)",
        "extra.camera.newRenderTask()",
        "extra.ping()",
    ] {
        assert!(code.contains(expected), "missing `{expected}` in:\n{code}");
    }
    for bad in [
        "nvBind.camera:newRenderTask",
        "nvBind.world:load",
        "nvBind.engine:keyPressed",
        "nvBind.engine:keyReleased",
        "nvBind.input:keyDown",
        "nvBind.input:keyUp",
        "extra.camera:newRenderTask",
        "extra:ping",
    ] {
        assert!(!code.contains(bad), "unexpected colon call `{bad}` in:\n{code}");
    }

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn explicit_files_pick_up_tsconfig_options_and_ambient_declarations() {
    let root = PathBuf::from(std::env::temp_dir()).join(format!(
        "tstl-rs-explicit-tsconfig-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src")).unwrap();

    std::fs::write(
        root.join("src/global.d.ts"),
        r#"
declare namespace nvBind {
  namespace engine {
    function close(this: void): void;
    function keyPressed(this: void, key: number): boolean;
  }
}
"#,
    )
    .unwrap();
    std::fs::write(
        root.join("src/main.ts"),
        r#"
Update = (dt: number) => {
  if (nvBind.engine.keyPressed(27)) {
    nvBind.engine.close();
  }
};
"#,
    )
    .unwrap();
    std::fs::write(
        root.join("tsconfig.json"),
        r#"{
  "compilerOptions": {
    "rootDir": "./src",
    "outDir": "./res/scripts",
    "target": "ES2025",
    "module": "CommonJS",
    "noEmitOnError": true,
  },
  "include": ["src/**/*.ts"],
  "tstl": {
    "luaTarget": "5.1",
    "noHeader": true,
    "luaLibImport": "require-minimal",
  }
}"#,
    )
    .unwrap();

    let bin = env!("CARGO_BIN_EXE_tstl");
    let status = Command::new(bin)
        .args(["--outDir", "res/scripts", "src/main.ts"])
        .current_dir(&root)
        .output()
        .expect("failed to run tstl binary");
    assert!(
        status.status.success(),
        "tstl failed: {}",
        String::from_utf8_lossy(&status.stderr)
    );

    let code = std::fs::read_to_string(root.join("res/scripts/main.lua")).unwrap();
    assert!(
        !code.contains("Generated with TypeScriptToLua"),
        "noHeader from tsconfig was not applied:\n{code}"
    );
    assert!(
        code.contains("nvBind.engine.keyPressed(27)"),
        "missing static call:\n{code}"
    );
    assert!(
        code.contains("nvBind.engine.close()"),
        "missing static call:\n{code}"
    );
    assert!(!code.contains("nvBind.engine:"), "unexpected colon call:\n{code}");

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn this_void_contextual_arrow_functions() {
    let source = r#"
declare let Update: (this: void, dt: number) => void;
declare let Reset: (this: void, x: number) => void;
declare function run(cb: (this: void, x: number) => number): number;
const f: (this: void, x: number) => number = x => x + 1;
function make(): (this: void, x: number) => string { return x => "v" + x; }
Update = (dt: number) => { Reset(dt); };
Reset = function(x: number) { Update(x); };
run(x => f(x));
"#;
    let options = CompilerOptions {
        no_header: true,
        lua_lib_import: LuaLibImportKind::Inline,
        ..Default::default()
    };
    let result = transpile_source(source, "main.ts", &options).expect("transpile failed");
    let code = result.code;
    assert!(
        !code.contains("function(____"),
        "contextual this:void arrow should not get a dummy self parameter:\n{code}"
    );
    assert!(code.contains("Update = function(dt)"), "missing Update(dt):\n{code}");
    assert!(
        code.contains("Reset = function(x)"),
        "missing Reset(x):\n{code}"
    );
    assert!(
        code.contains("f = function(x) return x + 1 end"),
        "missing contextual arrow initializer:\n{code}"
    );
    assert!(
        code.contains("return function(x) return \"v\" .. tostring(x) end"),
        "missing contextual returned arrow:\n{code}"
    );
    assert!(
        code.contains("function(x) return f(x) end"),
        "missing contextual callback argument:\n{code}"
    );
}

#[test]
fn this_void_index_ambient_with_index_source() {
    let root = PathBuf::from(std::env::temp_dir()).join(format!(
        "tstl-rs-index-ambient-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src/nvmod")).unwrap();

    std::fs::write(
        root.join("tsconfig.json"),
        r#"{
  "compilerOptions": {
    "rootDir": "./src/nvmod",
    "outDir": "./res/scripts",
    "target": "ES2025",
    "module": "CommonJS",
    "noEmitOnError": true,
  },
  "include": [ "src/nvmod/**/*.ts" ],
  "tstl": {
    "luaTarget": "5.1",
    "noHeader": true,
    "luaLibImport": "require-minimal",
  }
}"#,
    )
    .unwrap();
    std::fs::write(
        root.join("src/nvmod/keys.ts"),
        "export const Key = { Escape: 27 };\n",
    )
    .unwrap();
    std::fs::write(
        root.join("src/nvmod/math.ts"),
        "export interface vec2 { x: number; y: number }\nexport interface vec3 { x: number; y: number; z: number }\nexport interface vec4 { x: number; y: number; z: number; w: number }\n",
    )
    .unwrap();
    std::fs::write(
        root.join("src/nvmod/index.d.ts"),
        r#"declare type integer = number;

declare type vec2 = import( "./math").vec2;
declare type vec3 = import( "./math").vec3;
declare type vec4 = import( "./math").vec4;

declare let  Init: (this: void) => void;
declare let Destroy: (this: void) => void;
declare let Update: (this: void, dt: number) => void;
declare let Render: (this: void) => void;

declare type nvRenderTaskDef =
{
  shader: string,
  tex0: string,
  data: number[],
  dataSize: integer,
  indices: integer[],
  indexCount: integer,
  attr: [integer, integer, integer, integer]
}

declare namespace nvBind
{
  namespace engine
  {
    function close(this: void): void;
    function keyPressed(this: void, key: integer): boolean;
    function mousePressed(this: void, btn: integer): boolean;
    function keyJustPressed(this: void, ): integer;
    function mouseJustPressed(this: void, ): integer;
    function lockCursor(this: void, lock: boolean): void;
    function getCursorPos(this: void): vec2;
  }

  namespace world
  {
    function load(this: void, name: string): void;
    function loadGLTF(this: void, name: string): void;
    function unloadGLTF(this: void, name: string): void;
    function loadSkeleton(this: void, name: string): integer;
    function unloadSkeleton(this: void, id: integer): void;
    function applySkeleton(this: void, id: integer, shader: string): void;
    function animateSkeleton(this: void, id: integer, bone: integer, rotation: vec4): void;
  }

  namespace camera
  {
    function setView(this: void, pos: vec3, angle: vec3): void;
    function newRenderTask(this: void): integer;
    function deleteRenderTask(this: void, id: integer): void;
    function updateRenderTask(this: void, id: integer, rt: nvRenderTaskDef): void;
    function render(this: void, id: integer): void;
    function renderText(this: void, id: integer, txt: string): vec2;
  }
}
"#,
    )
    .unwrap();
    std::fs::write(
        root.join("src/nvmod/index.ts"),
        r#"import {Key} from './keys'
let S = {id: -1}
Init = () => {
  nvBind.world.load('world/main')
}

Destroy = () => {}
Update = (dt: number) => {
  if(nvBind.engine.keyPressed(Key.Escape)) {
    nvBind.engine.close()
  }
}
Render = () => {}
"#,
    )
    .unwrap();

    let bin = env!("CARGO_BIN_EXE_tstl");
    let status = Command::new(bin)
        .arg("-p")
        .arg("tsconfig.json")
        .current_dir(&root)
        .output()
        .expect("failed to run tstl binary");
    assert!(
        status.status.success(),
        "tstl failed: {}",
        String::from_utf8_lossy(&status.stderr)
    );
    let stdout = String::from_utf8_lossy(&status.stdout);
    assert!(
        stdout.lines().any(|line| line.ends_with("res/scripts/index.lua")),
        "emitted file list is missing index.lua:\n{stdout}"
    );

    let code = std::fs::read_to_string(root.join("res/scripts/index.lua")).unwrap();
    assert!(
        !code.contains("Generated with TypeScriptToLua"),
        "noHeader from tsconfig was not applied:\n{code}"
    );
    for expected in [
        "nvBind.world.load(\"world/main\")",
        "nvBind.engine.keyPressed(Key.Escape)",
        "nvBind.engine.close()",
    ] {
        assert!(code.contains(expected), "missing `{expected}` in:\n{code}");
    }
    for bad in [
        "nvBind.world:load",
        "nvBind.engine:keyPressed",
        "nvBind.engine:close",
    ] {
        assert!(!code.contains(bad), "unexpected colon call `{bad}` in:\n{code}");
    }
    assert!(
        code.contains("Update = function(dt)"),
        "this:void Update arrow should not get a dummy self parameter:\n{code}"
    );
    assert!(
        !code.contains("Update = function(____, dt)"),
        "unexpected dummy self parameter in Update:\n{code}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn printer_double_negation_escapes_and_large_integers() {
    let source = r#"
const x = 5;
console.log(-(-x));
const s = "a\x012";
console.log(s.length, s.charCodeAt(1), s.charCodeAt(2));
console.log(1000000000000000, 9007199254740991, 9007199254740991 + 0 === 9007199254740991);
"#;
    let out = run_ts(source);
    if out.is_empty() {
        return;
    }
    assert_eq!(
        out,
        "5\n3\t1\t50\n1000000000000000\t9007199254740991\ttrue\n"
    );
}

#[test]
fn side_effect_order_assignments_switch_and_destructuring() {
    let source = r#"
let n = 0;
function f() { n++; return 7; }
const o: any = {};
const x = (o.a = f());
console.log(x, o.a, n);
console.log((o.b = f()) + 1, o.b, n);
function ret() { n++; const q: any = {}; return (q.v = n * 10); }
console.log(ret(), n);
const arr: any = [1, 2, 3];
let m = 0;
function fl() { m++; return 2; }
const y = (arr.length = fl());
console.log(y, arr.length, m);

let log = "";
const arr2 = [1];
function key(): number { log += "k"; return 0; }
(log += "o", arr2)[key()] += 5;
console.log(log, arr2[0]);
log = "";
arr2[key()]++;
console.log(log, arr2[0]);
log = "";
const obj: any = { v: 1 };
function objKey(): string { log += "K"; return "v"; }
(log += "O", obj)[objKey()] += 2;
console.log(log, obj.v);
log = "";
(log += "O", obj)[objKey()]++;
console.log(log, obj.v);

let order = "";
const src: any = { a: "A", b: "B" };
const { [(order += "a", "a")]: va, [(order += "b", "b")]: vb } = src;
console.log(order, va, vb);
order = "";
const dst: any = {};
({ [(order += "a", "a")]: dst.a, [(order += "b", "b")]: dst.b } = src);
console.log(order, dst.a, dst.b);

let sc = 0;
function side(): any { sc++; return { v: sc }; }
let res = "";
switch (2) {
  case side()?.v:
    res += "a"; break;
  case side()?.v:
    res += "b"; break;
  case side()?.v:
    res += "c"; break;
  default:
    res += "d";
}
console.log(res, sc);
sc = 0; res = "";
switch (2) {
  case side()?.v + 5:
    res += "a"; break;
  case side()?.v:
    res += "b"; break;
}
console.log(res, sc);
"#;
    let out = run_ts(source);
    if out.is_empty() {
        return;
    }
    assert_eq!(
        out,
        "7\t7\t1\n8\t7\t2\n30\t3\n2\t2\t1\nok\t6\nk\t7\nOK\t3\nOK\t4\nab\tA\tB\nab\tA\tB\nb\t2\nb\t2\n"
    );
}

#[test]
fn async_try_return_evaluation_and_multi_return_bubbling() {
    let source = r#"
declare const $multi: any;
declare type LuaMultiReturn<T> = T;
async function atry_reject() {
  try { return await Promise.reject("bad"); }
  catch(e) { console.log("caught", e); }
  console.log("after");
  return 5;
}
async function atry_ok() {
  try { return await Promise.resolve(7); }
  catch(e) { console.log("no", e); }
  return 9;
}
function single(): number {
  try { return 3; } catch(e) { return 4; }
}
function m1(): LuaMultiReturn<[number, number]> {
  try { return $multi(1, 2); } catch(e) { return $multi(3, 4); }
}
function m2(): LuaMultiReturn<[string, number]> {
  try { return $multi("a", 2); } finally { console.log("fin"); }
}
function m3(): LuaMultiReturn<[number, number]> {
  try { try { return $multi(8, 9); } finally { console.log("inner"); } } catch(e) { return $multi(0, 0); } finally { console.log("outer"); }
}
function mcatch(): LuaMultiReturn<[number, number]> {
  try { throw "err"; } catch(e) { return $multi(5, 6); }
}
console.log(single());
console.log(m1());
console.log(m2());
console.log(m3());
console.log(mcatch());
atry_reject().then(v => console.log("res", v));
atry_ok().then(v => console.log("ok", v));
"#;
    let out = run_ts(source);
    if out.is_empty() {
        return;
    }
    assert_eq!(
        out,
        "3\n1\t2\nfin\na\t2\ninner\nouter\n8\t9\n5\t6\ncaught\tbad\nafter\nres\t5\nok\t7\n"
    );
}

#[test]
fn type_inference_contextual_this_templates_and_optional_calls() {
    let source = r#"
class C {
  s: string = "hi";
  f(): string[] { return ["a", "b"]; }
  static arr: string[] = ["x", "y"];
}
const c = new C();
console.log(c.s.toUpperCase(), c.f().join(","), C.arr.join("-"));
function fr() { return ["c", "d"]; }
console.log(fr().join("+"));

for (let s = "abc", i = 0; i < 1; i++) {
  console.log(s.toUpperCase());
}

function destructParam({ a }: { a: string }) { return a.toUpperCase(); }
console.log(destructParam({ a: "hi" }));

const obj = { a: "x", b: "y" };
console.log(Object.entries(obj).map(([k, v]) => k + ":" + v.toUpperCase()).sort().join(","));
console.log(Array.from(["a", "b"], x => x.toUpperCase()).join(","));

const m = new Map<string, string>([["k", "v"]]);
m.forEach((v, k) => console.log("map", k, v.toUpperCase()));
const st = new Set<string>(["q"]);
st.forEach(v => console.log("set", v.toUpperCase()));

interface I { f: (this: void, x: number) => number; }
const o: I = { f(x) { return x + 1; } };
console.log(o.f(2));

class D {
  f: (this: void, x: number) => number = x => x + 1;
  m(this: void, x: number) { return x * 2; }
}
const d: D = new D();
console.log(d.f(4), d.m(3));

function tag(strings: TemplateStringsArray, ...values: number[]) {
  return strings[0] + strings.raw[0] + values[0] + strings[1];
}
console.log(tag`a${1}b`);

const arrow = (x: number) => x + 1;
let maybeFn: ((x: number) => number) | undefined = arrow;
console.log(maybeFn?.(41));
let missing: ((x: number) => number) | undefined = undefined;
console.log(missing?.(1));
const str = "abc";
console.log((str as any as string).foo?.());

let order = "";
function key(name: string): any { order += name; return { trim() { return name; } }; }
const src2: any = { a: "A", b: "B" };
const { [key("a")?.trim()]: da, [key("b")?.trim()]: db } = src2;
console.log(order, da, db);
"#;
    let out = run_ts(source);
    if out.is_empty() {
        return;
    }
    assert_eq!(
        out,
        "HI\ta,b\tx-y\nc+d\nABC\nHI\na:X,b:Y\nA,B\nmap\tk\tV\nset\tQ\n3\n5\t6\naa1b\n42\nnil\nnil\nab\tA\tB\n"
    );
}

#[test]
fn import_equals_uses_module_export_type() {
    let lua = match lua_command() {
        Some(l) => l,
        None => return,
    };
    let root = PathBuf::from(std::env::temp_dir()).join(format!(
        "tstl-rs-import-equals-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("helper.ts"),
        r#"function hello(this: void, name: string) { console.log("hi", name); }
export = hello;
"#,
    )
    .unwrap();
    std::fs::write(
        root.join("main.ts"),
        r#"import hello = require("./helper");
hello("bob");
"#,
    )
    .unwrap();
    std::fs::write(
        root.join("tsconfig.json"),
        r#"{
  "compilerOptions": { "rootDir": ".", "outDir": "out" },
  "tstl": { "noHeader": true, "luaLibImport": "inline", "strict": true },
  "include": ["main.ts", "helper.ts"]
}"#,
    )
    .unwrap();
    let bin = env!("CARGO_BIN_EXE_tstl");
    let status = Command::new(bin)
        .arg("-p")
        .arg("tsconfig.json")
        .current_dir(&root)
        .output()
        .expect("failed to run tstl");
    assert!(
        status.status.success(),
        "tstl failed: {}",
        String::from_utf8_lossy(&status.stderr)
    );
    let code = std::fs::read_to_string(root.join("out/main.lua")).unwrap();
    assert!(!code.contains("hello(nil"), "unexpected nil self context:\n{code}");
    let out = Command::new(lua)
        .arg("main.lua")
        .current_dir(root.join("out"))
        .output()
        .expect("failed to run lua");
    assert!(
        out.status.success(),
        "lua failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "hi\tbob\n");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn jsdoc_comments_are_preserved_unless_removed() {
    let source = r#"
/** Adds two values. */
function add(this: void, a: number, b: number) {
  return a + b;
}
/** Class description */
class C {
  /** Field description */
  x: number = 1;
  /** Method description */
  m() { return this.x; }
}
"#;
    let options = CompilerOptions {
        no_header: true,
        lua_lib_import: LuaLibImportKind::Inline,
        ..Default::default()
    };
    let result = transpile_source(source, "main.ts", &options).expect("transpile failed");
    assert!(result.code.contains("Adds two values."), "{}", result.code);
    assert!(result.code.contains("Class description"), "{}", result.code);
    assert!(result.code.contains("Method description"), "{}", result.code);

    let mut removed = options.clone();
    removed.remove_comments = true;
    let result = transpile_source(source, "main.ts", &removed).expect("transpile failed");
    assert!(!result.code.contains("Adds two values."), "{}", result.code);
    assert!(!result.code.contains("Class description"), "{}", result.code);
    assert!(!result.code.contains("Method description"), "{}", result.code);
}

#[test]
fn project_import_elision_no_resolve_ambient_const_enum_paths_and_outputs() {
    let lua = match lua_command() {
        Some(l) => l,
        None => return,
    };
    let root = PathBuf::from(std::env::temp_dir()).join(format!(
        "tstl-rs-p5-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&root);
    let proj = root.join("proj");
    std::fs::create_dir_all(proj.join("src/lib")).unwrap();
    std::fs::create_dir_all(proj.join("node_modules/mycfg")).unwrap();
    std::fs::write(
        proj.join("tsconfig.json"),
        r#"{
  "extends": "mycfg",
  "compilerOptions": {
    "rootDir": "src",
    "paths": { "@lib/*": ["src/lib/*"] },
    "noResolvePaths": ["native"]
  },
  "tstl": { "noHeader": true, "luaLibImport": "inline", "extension": ".luau" },
  "include": ["src/**/*"]
}"#,
    )
    .unwrap();
    std::fs::write(
        proj.join("node_modules/mycfg/package.json"),
        r#"{ "tsconfig": "base.json" }"#,
    )
    .unwrap();
    std::fs::write(
        proj.join("node_modules/mycfg/base.json"),
        r#"{ "compilerOptions": { "outDir": "../../out" } }"#,
    )
    .unwrap();
    std::fs::write(
        proj.join("src/values.ts"),
        "export const DEFAULT_X = 10;\n",
    )
    .unwrap();
    std::fs::write(
        proj.join("src/lib/my.util.ts"),
        "export const two = 2;\n",
    )
    .unwrap();
    std::fs::write(
        proj.join("src/enum.ts"),
        "export const enum CE { A = 1, B = 2 }\n",
    )
    .unwrap();
    std::fs::write(
        proj.join("src/native.d.ts"),
        r#"declare module "native" {
  /** @customName luaMul */
  export function mul(this: void, a: number, b: number): number;
}"#,
    )
    .unwrap();
    std::fs::write(
        proj.join("src/dec.ts"),
        "export function dec(value: any) { return value; }\n",
    )
    .unwrap();
    std::fs::write(
        proj.join("src/main.ts"),
        r#"import { DEFAULT_X } from "./values";
import { two } from "@lib/my.util";
import { CE } from "./enum";
import { mul } from "native";
import { dec } from "./dec";
/** Adds numbers. */
function add(this: void, x: number = DEFAULT_X) { return x + two; }
/** Class description */
@dec
class C {
  /** method description */
  m() { return mul(3, 4) + CE.A + CE.B; }
}
console.log(add(), new C().m());
"#,
    )
    .unwrap();

    let bin = env!("CARGO_BIN_EXE_tstl");
    let status = Command::new(bin)
        .arg("-p")
        .arg("tsconfig.json")
        .current_dir(&proj)
        .output()
        .expect("failed to run tstl");
    assert!(
        status.status.success(),
        "tstl failed: {}",
        String::from_utf8_lossy(&status.stderr)
    );
    for rel in [
        "out/main.luau",
        "out/lib/my_util.luau",
        "out/values.luau",
        "out/enum.luau",
    ] {
        assert!(proj.join(rel).is_file(), "missing {}", rel);
    }
    let main_code = std::fs::read_to_string(proj.join("out/main.luau")).unwrap();
    assert!(main_code.contains("require(\"values\")"), "{main_code}");
    assert!(main_code.contains("require(\"lib.my_util\")"), "{main_code}");
    assert!(main_code.contains("require(\"native\")"), "{main_code}");
    assert!(main_code.contains("require(\"dec\")"), "{main_code}");
    assert!(main_code.contains("luaMul(3, 4)"), "{main_code}");
    assert!(!main_code.contains("require(\"enum\")"), "{main_code}");
    assert!(!main_code.contains("CE"), "{main_code}");
    assert!(main_code.contains("Adds numbers."), "{main_code}");
    assert!(main_code.contains("Class description"), "{main_code}");
    assert!(main_code.contains("method description"), "{main_code}");

    std::fs::write(
        proj.join("out/native.lua"),
        "return { luaMul = function(a, b) return a * b end }\n",
    )
    .unwrap();
    let out = Command::new(lua)
        .arg("-e")
        .arg("package.path = \"./?.luau;./?/init.luau;\" .. package.path")
        .arg("main.luau")
        .current_dir(proj.join("out"))
        .output()
        .expect("failed to run lua");
    assert!(
        out.status.success(),
        "lua failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "12\t15\n");

    // rootDir without outDir emits relative to the project root.
    let noroot = root.join("noroot");
    std::fs::create_dir_all(noroot.join("src")).unwrap();
    std::fs::write(
        noroot.join("tsconfig.json"),
        r#"{ "compilerOptions": { "rootDir": "src" }, "tstl": { "noHeader": true, "luaLibImport": "inline" }, "include": ["src/**/*"] }"#,
    )
    .unwrap();
    std::fs::write(noroot.join("src/main.ts"), "console.log(42);\n").unwrap();
    let status = Command::new(bin)
        .arg("-p")
        .arg("tsconfig.json")
        .current_dir(&noroot)
        .output()
        .expect("failed to run tstl");
    assert!(status.status.success(), "{}", String::from_utf8_lossy(&status.stderr));
    assert!(noroot.join("main.lua").is_file());
    assert!(!noroot.join("src/main.lua").exists());

    // paths without baseUrl resolve relative to the tsconfig directory.
    let paths_parent = root.join("paths-parent");
    let paths_proj = paths_parent.join("proj");
    std::fs::create_dir_all(paths_proj.join("src/lib")).unwrap();
    std::fs::write(
        paths_proj.join("tsconfig.json"),
        r#"{ "compilerOptions": { "paths": { "@lib/*": ["src/lib/*"] }, "outDir": "out" }, "tstl": { "noHeader": true, "luaLibImport": "inline" }, "include": ["src/**/*"] }"#,
    )
    .unwrap();
    std::fs::write(paths_proj.join("src/lib/u.ts"), "export const u = 5;\n").unwrap();
    std::fs::write(
        paths_proj.join("src/main.ts"),
        "import { u } from \"@lib/u\";\nconsole.log(u);\n",
    )
    .unwrap();
    let status = Command::new(bin)
        .arg("-p")
        .arg("proj/tsconfig.json")
        .current_dir(&paths_parent)
        .output()
        .expect("failed to run tstl");
    assert!(status.status.success(), "{}", String::from_utf8_lossy(&status.stderr));
    let paths_main = paths_proj.join("out/src/main.lua");
    assert!(paths_main.is_file());
    let paths_code = std::fs::read_to_string(&paths_main).unwrap();
    assert!(paths_code.contains("require(\"src.lib.u\")"), "{paths_code}");
    let out = Command::new(lua)
        .arg("src/main.lua")
        .current_dir(paths_proj.join("out"))
        .output()
        .expect("failed to run lua");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "5\n");

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn builtins_console_assert_string_access_custom_name_and_boolean() {
    let source = r#"
try { console.assert(false, "bad %d", 5); } catch (e: any) { console.log("assert", e); }
console.assert(true, "ok %d", 1);
const s: string = "abc";
console.log(s["length" as any], s["1" as any], s[1 as any], s.length);
class C {
  /** @customName luaX */
  x: number = 5;
}
const a = new C();
a.x = 7;
console.log(a.x, (a as any).luaX);
console.log(Boolean(0), Boolean(""), Boolean(NaN), Boolean(false), Boolean(null), Boolean(undefined), Boolean(1), Boolean("x"), Boolean([]), Boolean({}));
let calls = 0;
function side(this: void) { calls++; return 0; }
console.log(Boolean(side()), calls);
"#;
    let out = run_ts(source);
    if out.is_empty() {
        return;
    }
    let mut lines = out.lines();
    let first = lines.next().unwrap();
    assert!(first.starts_with("assert\t"), "{first}");
    assert!(first.contains("bad 5"), "{first}");
    assert!(!first.contains("bad %d"), "{first}");
    let rest: Vec<&str> = lines.collect();
    assert_eq!(
        rest.join("\n"),
        "nil\tnil\tb\t3\n7\tnil\nfalse\tfalse\tfalse\tfalse\tfalse\tfalse\ttrue\ttrue\ttrue\ttrue\nfalse\t1"
    );
}

#[test]
fn luajit_target_uses_goto_for_continue() {
    let source = r#"
const out: string[] = [];
for (let i = 0; i < 3; i++) {
  switch (i) {
    case 1: continue;
    default: out.push("x" + i);
  }
  out.push("after" + i);
}
console.log(out.join(","));
"#;
    let options = CompilerOptions {
        no_header: true,
        lua_lib_import: LuaLibImportKind::Inline,
        lua_target: tstl_rs::LuaTarget::LuaJit,
        ..Default::default()
    };
    let result = transpile_source(source, "main.ts", &options).expect("transpile failed");
    assert!(
        result.code.contains("goto __continue"),
        "LuaJIT target should use goto:\n{}",
        result.code
    );
    if Command::new("luajit").arg("-v").output().is_err() {
        return;
    }
    let dir = std::env::temp_dir().join(format!(
        "tstl-rs-luajit-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("main.lua");
    std::fs::write(&file, &result.code).unwrap();
    let output = Command::new("luajit")
        .arg(&file)
        .current_dir(&dir)
        .output()
        .expect("failed to run luajit");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        output.status.success(),
        "luajit failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        result.code
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "x0,after0,x2,after2\n"
    );
}

#[test]
fn extra_edge_cases_optional_spread_compound_order_contextual_assignment_and_accessor_diagnostic() {
    let source = r#"
const add2 = (a: number, b: number) => a + b;
let maybe: ((a: number, b: number) => number) | undefined = add2;
const pair: [number, number] = [4, 5];
console.log(maybe?.(...pair));

let x = 1;
x += (x = 5, 2);
console.log(x);

const um = new Map([["a", "x"]]);
um.forEach(v => console.log(v.toUpperCase()));

interface J { f: (this: void, x: number) => number; }
let jo: J;
jo = { f(x) { return x + 10; } };
console.log(jo.f(5));
"#;
    let out = run_ts(source);
    if !out.is_empty() {
        assert_eq!(out, "9\n3\nX\n15\n");
    }

    let options = CompilerOptions {
        no_header: true,
        lua_lib_import: LuaLibImportKind::Inline,
        ..Default::default()
    };
    let err = transpile_source(
        "const o = { get x() { return 1; } };",
        "main.ts",
        &options,
    )
    .expect_err("object literal accessor should be rejected");
    assert!(
        err.contains("Accessors in object literal are not supported"),
        "{err}"
    );
}
