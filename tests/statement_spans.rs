use pixi_byte::statement_spans_for_test;

fn assert_partitions(source: &str) {
    let spans = statement_spans_for_test(source);
    assert!(!spans.is_empty(), "no spans for: {source}");
    let mut rebuilt = String::new();
    let mut expected_start = 0usize;
    for (start, end) in &spans {
        assert_eq!(*start, expected_start, "gap in: {source}");
        assert!(start < end, "empty span in: {source}");
        rebuilt.push_str(&source[*start..*end]);
        expected_start = *end;
    }
    assert_eq!(expected_start, source.len(), "short tail in: {source}");
    assert_eq!(rebuilt, source, "rebuild mismatch: {source}");
}

#[test]
fn partitions_small_sources() {
    let sources = [
        "try { a(); } catch (e) { g(e); } finally { h(); }\n",
        "if (x) { a(); } else { b(); }\nnext();\n",
        "for (let i = 0; i < 3; i += 1) { a(i); }\ndone();\n",
        "outer: for (const x of xs) { if (x) break outer; }\n",
        "const t = `a ${b} c`;\nconst o = { k: 1 };\n",
    ];
    for source in sources {
        assert_partitions(source);
    }
}

#[test]
fn partitions_crates_io_client_chunk() {
    let paths = [
        "/tmp/mirror/_app/immutable/chunks/CgpYk-Aj.js",
        "/tmp/crates/CgpYk-Aj.js",
    ];
    let Some(source) = paths
        .iter()
        .find_map(|path| std::fs::read_to_string(path).ok())
    else {
        println!("SKIP: no downloaded crates.io client chunk");
        return;
    };
    assert_partitions(&source);
}
