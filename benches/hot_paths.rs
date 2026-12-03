//! VM ホットパスのベンチマーク。
//!
//! `vm_bench.rs` が算術・制御構文・配列まわりを、`string_ops.rs` が文字列を
//! 担当するのに対し、このベンチは「速度を 2 倍にする」ための分解能を与える
//! ことを目的に、以下のレイヤを別々に測る。
//!
//! - `dispatch`: 1 opcode あたりのインタープリタループ + `execute` 呼び出しの
//!   固定費（空チャンク）。
//! - `property` / `object_alloc`: プロパティ読み書きとオブジェクト生成。
//! - `call`: 関数呼び出し（再帰・メソッド・クロージャ）。
//! - `scope`: スコープ生成とクロージャ束縛。
//! - `builtin`: JSON / RegExp / 配列メソッドなど組み込み経由の処理。
//! - `exception`: throw / catch の巻き戻しコスト。
//! - `compile`: lex → parse → compile（eval ごとに払う固定費）。
//!
//! 各ワークロードは結果を assert する。ホットパス最適化で意味論が崩れた場合、
//! ベンチが静かに速くなるのではなく失敗するようにするため。

use std::hint::black_box;

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use pixi_byte::JSEngine;
use pixi_byte::compiler::BytecodeChunk;

/// 1 回の `execute` でワークロード全体を実行する形で測る。
fn bench_script(c: &mut Criterion, group: &str, name: &str, source: &str, expected: &str) {
    let mut group = c.benchmark_group(group);
    let mut engine = JSEngine::new();
    let chunk: BytecodeChunk = engine.compile(source).expect("workload must compile");
    group.bench_function(BenchmarkId::new(name, 1), |b| {
        let mut engine = black_box(JSEngine::new());
        b.iter(|| {
            let result = black_box(engine.execute(&chunk, None)).expect("workload must run");
            assert_eq!(result.to_string(), expected, "workload result mismatch");
        });
    });
    group.finish();
}

/// インタープリタループの固定費（opcode 実行なし）。
fn benchmark_dispatch(c: &mut Criterion) {
    let mut group = c.benchmark_group("dispatch");
    let mut engine = JSEngine::new();
    let empty = engine.compile("").expect("empty chunk must compile");
    group.bench_function("empty_chunk", |b| {
        let mut engine = black_box(JSEngine::new());
        b.iter(|| {
            black_box(engine.execute(&empty, None)).expect("empty chunk must run");
        });
    });
    group.finish();

    // 空ループ: 条件分岐 + インクリメント + ジャンプだけのコスト。
    bench_script(
        c,
        "dispatch",
        "empty_loop_10k",
        "let s = 0; for (let i = 0; i < 10000; i++) { s = s + 1; } s",
        "10000",
    );
}

/// プロパティ読み書き。同一形状（モノモルフィック）と、動的キーを分けて測る。
fn benchmark_property(c: &mut Criterion) {
    bench_script(
        c,
        "property",
        "own_monomorphic",
        "let o = { a: 1, b: 2, c: 3 }; let s = 0; \
         for (let i = 0; i < 5000; i++) { o.a = i; s = s + o.a + o.b + o.c; } s",
        "12522500",
    );
    bench_script(
        c,
        "property",
        "prototype_chain",
        "function A() { this.x = 1; } A.prototype.y = 2; let o = new A(); let s = 0; \
         for (let i = 0; i < 5000; i++) { s = s + o.x + o.y; } s",
        "15000",
    );
    bench_script(
        c,
        "property",
        "computed_key",
        "let o = {}; let s = 0; \
         for (let i = 0; i < 2000; i++) { let k = \"k\" + (i % 10); o[k] = i; s = s + o[k]; } s",
        "1999000",
    );
    bench_script(
        c,
        "property",
        "global_var",
        "var g = 0; for (let i = 0; i < 5000; i++) { g = g + 1; } g",
        "5000",
    );
}

/// オブジェクト / インスタンス生成。
fn benchmark_object_alloc(c: &mut Criterion) {
    bench_script(
        c,
        "object_alloc",
        "object_literal",
        "let s = 0; for (let i = 0; i < 2000; i++) { let o = { x: i, y: 1 }; s = s + o.x; } s",
        "1999000",
    );
    bench_script(
        c,
        "object_alloc",
        "class_instance",
        "class P { constructor(x, y) { this.x = x; this.y = y; } d() { return this.x + this.y; } } \
         let s = 0; for (let i = 0; i < 2000; i++) { s = s + new P(i, 1).d(); } s",
        "2001000",
    );
}

/// 関数呼び出し。フレーム生成・引数束縛・戻り値のコスト。
fn benchmark_call(c: &mut Criterion) {
    bench_script(
        c,
        "call",
        "direct_5k",
        "function add(a, b) { return a + b; } let s = 0; \
         for (let i = 0; i < 5000; i++) { s = add(s, 1); } s",
        "5000",
    );
    bench_script(
        c,
        "call",
        "method_5k",
        "let o = { n: 0, inc(x) { this.n = this.n + x; return this.n; } }; let s = 0; \
         for (let i = 0; i < 5000; i++) { s = o.inc(1); } s",
        "5000",
    );
    bench_script(
        c,
        "call",
        "recursion_fib18",
        "function fib(n) { if (n < 2) { return n; } return fib(n - 1) + fib(n - 2); } fib(18)",
        "2584",
    );
    bench_script(
        c,
        "call",
        "closure_capture_3k",
        "function make(a) { return function (b) { return a + b; }; } \
         let f = make(1); let s = 0; for (let i = 0; i < 3000; i++) { s = f(s); } s",
        "3000",
    );
}

/// スコープ。ループ内でクロージャを作る（`EnterScope` / `CloneScope` /
/// 終了時 reclaim のコストを含む）。
fn benchmark_scope(c: &mut Criterion) {
    bench_script(
        c,
        "scope",
        "block_scope_3k",
        "let s = 0; for (let i = 0; i < 3000; i++) { let x = i; { let y = x + 1; s = s + y; } } s",
        "4501500",
    );
    bench_script(
        c,
        "scope",
        "closure_per_iter_2k",
        "function mk(x) { return function () { return x; }; } let s = 0; \
         for (let i = 0; i < 2000; i++) { let f = mk(i); s = s + f(); } s",
        "1999000",
    );
}

/// 組み込み経由の処理。ネイティブ関数ディスパッチと引数 Vec のコスト。
fn benchmark_builtin(c: &mut Criterion) {
    bench_script(
        c,
        "builtin",
        "array_push_2k",
        "let a = []; for (let i = 0; i < 2000; i++) { a.push(i); } a.length",
        "2000",
    );
    bench_script(
        c,
        "builtin",
        "array_iterate_2k",
        "let a = []; for (let i = 0; i < 2000; i++) { a.push(i); } let s = 0; \
         for (const v of a) { s = s + v; } s",
        "1999000",
    );
    bench_script(
        c,
        "builtin",
        "json_roundtrip_1k",
        "let o = { a: 1, b: [1, 2, 3], c: \"x\" }; let s = 0; \
         for (let i = 0; i < 1000; i++) { s = s + JSON.parse(JSON.stringify(o)).b.length; } s",
        "3000",
    );
    bench_script(
        c,
        "builtin",
        "regexp_test_2k",
        "let re = /[a-z]+[0-9]+/; let s = 0; \
         for (let i = 0; i < 2000; i++) { if (re.test(\"abc123\")) { s = s + 1; } } s",
        "2000",
    );
    bench_script(
        c,
        "builtin",
        "math_floor_5k",
        "let s = 0; for (let i = 0; i < 5000; i++) { s = s + Math.floor(i / 3); } s",
        "4164167",
    );
}

/// 例外の巻き戻し。
fn benchmark_exception(c: &mut Criterion) {
    bench_script(
        c,
        "exception",
        "throw_catch_1k",
        "let s = 0; for (let i = 0; i < 1000; i++) { try { throw 1; } catch (e) { s = s + e; } } s",
        "1000",
    );
}

/// コンパイル（lex → parse → compile）の固定費。
fn benchmark_compile(c: &mut Criterion) {
    let mut source = String::from("let total = 0;\n");
    for i in 0..50 {
        source.push_str(&format!(
            "function f{i}(a, b) {{ let o = {{ x: a, y: b }}; return o.x + o.y * {i}; }}\n"
        ));
        source.push_str(&format!("total = total + f{i}({i}, 2);\n"));
    }
    let mut group = c.benchmark_group("compile");
    group.bench_function("medium_scope_50_fns", |b| {
        let mut engine = black_box(JSEngine::new());
        b.iter(|| {
            black_box(engine.compile(black_box(&source))).expect("source must compile");
        });
    });
    group.finish();
}

criterion_group!(
    benches,
    benchmark_dispatch,
    benchmark_property,
    benchmark_object_alloc,
    benchmark_call,
    benchmark_scope,
    benchmark_builtin,
    benchmark_exception,
    benchmark_compile
);
criterion_main!(benches);
