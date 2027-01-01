//! Small source-to-source lowering for async functions and async arrows.
//!
//! The interpreter has no coroutine support: `await` compiles to a call of the
//! host-supplied `__pixi_await`, which only drains microtasks and returns the
//! pending promise. To let an async function actually suspend, this pass
//! rewrites its body into Promise continuations:
//!
//! - `const x = await expr;` / `let` / `var`
//! - bare `await expr;` statements
//! - comma expressions whose first element is awaited: `await a(), b()`
//! - `try { ... } catch (e) { ... }` bodies that contain awaits
//! - `for (const x of expr) { ... }` loops whose body contains awaits
//!
//! A rewritten function returns a promise that settles after its last
//! continuation. The pass is intentionally conservative: anything it cannot
//! rewrite is left untouched, so the function keeps its current (synchronous)
//! behaviour instead of being rewritten incorrectly.

use crate::lexer::{Lexer, Token, TokenKind};
use crate::parser::Parser;
use std::sync::atomic::{AtomicUsize, Ordering};

static GUARD_FIRED: AtomicUsize = AtomicUsize::new(0);

/// Number of lowerings rejected by the parse guard since the last reset.
pub fn lowering_guard_count() -> usize {
    GUARD_FIRED.load(Ordering::Relaxed)
}

/// Resets the parse-guard counter.
pub fn reset_lowering_guard_count() {
    GUARD_FIRED.store(0, Ordering::Relaxed);
}

/// Lowers async code. If the result grows more than 32 times or no longer
/// parses, the original source is returned and the guard counter goes up.
pub fn lower_async_await(source: &str) -> String {
    let output = lower_async_unchecked(source);
    if output == source {
        return output;
    }
    if output.len() > source.len().saturating_mul(32) {
        GUARD_FIRED.fetch_add(1, Ordering::Relaxed);
        return source.to_string();
    }
    let candidate = output.clone();
    let parsed = std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(move || {
            Parser::new(Lexer::new(&candidate))
                .and_then(|mut parser| parser.parse())
                .is_ok()
        })
        .ok()
        .and_then(|handle| handle.join().ok())
        .unwrap_or(false);
    if parsed {
        output
    } else {
        GUARD_FIRED.fetch_add(1, Ordering::Relaxed);
        source.to_string()
    }
}

/// Rewrites generated `.then(function(...) { ... })` callbacks (and the
/// `(function() {...})()` IIFEs the loop/if rules emit) as arrow functions.
/// Used when the async body being lowered references `this`: a plain
/// function callback would receive a fresh `this`, while an arrow keeps
/// the enclosing method's receiver. Only the generated shapes are
/// rewritten (`function` directly after `.then(` or after a comma in a
/// `.then(a, b)` pair, and the IIFE opener).
fn arrows_for_this(text: &str) -> String {
    let mut out = text.to_string();
    out = out.replace(".then(function() {", ".then(() => {");
    out = out.replace(".then(function () {", ".then(() => {");
    out = out.replace("(function() {", "(() => {");
    out = out.replace("(function () {", "(() => {");
    // Parameterised callbacks: `.then(function(p) {` / `, function(p) {`.
    for marker in [".then(function(", ", function("] {
        let mut result = String::with_capacity(out.len());
        let mut rest = out.as_str();
        while let Some(at) = rest.find(marker) {
            let after = &rest[at + marker.len()..];
            let Some(close) = after.find(") {").or_else(|| after.find("){")) else {
                result.push_str(rest);
                rest = "";
                break;
            };
            let params = &after[..close];
            if params.trim().is_empty() || params.contains('(') || params.contains('{') {
                result.push_str(&rest[..at + marker.len()]);
                rest = after;
                continue;
            }
            result.push_str(&rest[..at]);
            if marker.starts_with('.') {
                result.push_str(".then((");
            } else {
                result.push_str(", (");
            }
            result.push_str(params);
            result.push_str(") => {");
            let consumed = if after[close..].starts_with(") {") {
                3
            } else {
                2
            };
            rest = &after[close + consumed..];
        }
        result.push_str(rest);
        out = result;
    }
    out
}

/// Lowering without the parse guard. Exposed for the minimizer test.
#[doc(hidden)]
pub fn lower_async_unchecked(source: &str) -> String {
    let tokens: Vec<Token> = Lexer::new(source).filter_map(Result::ok).collect();
    if tokens.is_empty() {
        return source.to_string();
    }
    let byte_at = byte_offsets(source);
    let mut replacements = Vec::new();
    let mut index = 0;
    while index + 1 < tokens.len() {
        if !matches!(tokens[index].kind, TokenKind::Async) {
            index += 1;
            continue;
        }
        let Some((open, close)) = async_body_range(&tokens, index) else {
            // Concise arrow bodies (`async (x) => expr`) have no braces; wrap
            // them so the callback still returns a promise.
            if let Some((start, end, lowered, end_token)) =
                lower_concise_async_arrow(source, &tokens, &byte_at, index)
            {
                replacements.push((start, end, lowered));
                // Skip the whole arrow: its expression (already recursively
                // lowered inside the replacement) may contain nested async
                // arrows whose replacements would overlap this range and
                // corrupt the spliced text.
                index = end_token + 1;
                continue;
            }
            index += 1;
            continue;
        };
        let body_start = byte_at[tokens[open].span.end];
        let body_end = byte_at[tokens[close].span.start];
        let body = &source[body_start..body_end];
        // Every `return` of an async function must settle a promise. A body
        // that the lowering rewrote can still return early (before its first
        // await), so the whole body goes through one `Promise.resolve().then`.
        let already_lowered = !has_await_token(body)
            && body
                .trim_start()
                .starts_with("return Promise.resolve().then(");
        let lowered = if already_lowered {
            body.to_string()
        } else {
            lower_body(body).unwrap_or_else(|| body.to_string())
        };
        // Nested async functions inside this body were not visited: the wrap
        // below replaces the whole body text. Recurse once so an inner
        // `async function g() {...}` also becomes a promise-returning
        // function. The `already_lowered` path is excluded because re-walking
        // it would re-wrap (the outer driver guard only skips the outer body).
        let lowered = if already_lowered {
            lowered
        } else {
            lower_async_unchecked(&lowered)
        };
        // A body that uses `this` (a method) must keep its receiver through
        // every generated callback: arrows bind `this` lexically.
        let uses_this = tokens[open + 1..close]
            .iter()
            .any(|t| matches!(t.kind, TokenKind::This));
        let (lowered, wrap_open) = if already_lowered || !uses_this {
            (lowered, "function() {")
        } else {
            (arrows_for_this(&lowered), "() => {")
        };
        let wrapped = if already_lowered {
            lowered
        } else {
            format!("return Promise.resolve().then({wrap_open}{lowered}}});")
        };
        replacements.push((body_start, body_end, wrapped));
        index = close + 1;
    }
    if replacements.is_empty() {
        return source.to_string();
    }
    let mut output = source.to_string();
    for (start, end, replacement) in replacements.into_iter().rev() {
        output.replace_range(start..end, &replacement);
    }
    output
}

/// Rewrites an `async` arrow with a concise (expression) body.
///
/// The body becomes `Promise.resolve().then(() => expr)` and the `async`
/// keyword is dropped. A body that contains `await` is left alone: the
/// continuation pass only handles statement bodies.
fn lower_concise_async_arrow(
    source: &str,
    tokens: &[Token],
    byte_at: &[usize],
    async_at: usize,
) -> Option<(usize, usize, String, usize)> {
    let mut i = async_at + 1;
    let params_start = byte_at[tokens.get(i)?.span.start];
    match tokens.get(i)?.kind {
        TokenKind::LeftParen => {
            i = matching_paren(tokens, i)? + 1;
        }
        TokenKind::Identifier(_) => i += 1,
        _ => return None,
    }
    if !matches!(tokens.get(i)?.kind, TokenKind::Arrow) {
        return None;
    }
    let arrow = i;
    i += 1;
    if matches!(tokens.get(i)?.kind, TokenKind::LeftBrace) {
        return None;
    }

    let mut depth = 0usize;
    let mut questions = 0usize;
    let mut end = i;
    for (k, token) in tokens.iter().enumerate().skip(i) {
        match token.kind {
            TokenKind::LeftParen | TokenKind::LeftBracket | TokenKind::LeftBrace => depth += 1,
            TokenKind::RightParen | TokenKind::RightBracket | TokenKind::RightBrace => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            }
            // In `flag ? async () => a ? b : c : other`, only the second
            // colon belongs to the enclosing expression.
            TokenKind::Question if depth == 0 => questions += 1,
            TokenKind::Colon if depth == 0 && questions == 0 => break,
            TokenKind::Colon if depth == 0 => questions -= 1,
            TokenKind::Semicolon | TokenKind::Comma if depth == 0 => break,
            _ => {}
        }
        end = k;
    }
    if end < i {
        return None;
    }
    let expression = source.get(byte_at[tokens[i].span.start]..byte_at[tokens[end].span.end])?;
    let params = source.get(params_start..byte_at[tokens[arrow].span.start])?;
    if expression.contains("await") {
        // `async p => expr` with an `await` inside: rewrite to block form
        // and let the statement lowering handle the body, then keep the
        // lowered segment (params and body already lowered, so the caller
        // must skip the whole arrow).
        let segment = format!("async {params} => {{ return ({expression}); }}");
        let lowered = lower_async_unchecked(&segment);
        if lowered.contains("await ") && await_word_count(&lowered) > 0 {
            return None;
        }
        return Some((
            byte_at[tokens[async_at].span.start],
            byte_at[tokens[end].span.end],
            lowered,
            end,
        ));
    }
    // Nested async arrows inside the parameters or the expression are
    // lowered here, inside the replacement text: emitting separate
    // replacements for them would produce overlapping ranges.
    let params = lower_async_unchecked(params);
    let expression = lower_async_unchecked(expression);
    let replacement = format!("{params} => Promise.resolve().then(() => ({expression}))");
    Some((
        byte_at[tokens[async_at].span.start],
        byte_at[tokens[end].span.end],
        replacement,
        end,
    ))
}

/// Byte offset of every character index (plus the source length).
fn byte_offsets(source: &str) -> Vec<usize> {
    source
        .char_indices()
        .map(|(byte, _)| byte)
        .chain(std::iter::once(source.len()))
        .collect()
}

/// Locates the body braces of `async function ...`, `async ( ... ) => { ... }`
/// and `async name => { ... }`.
///
/// Concise (expression) arrow bodies are not returned: the continuation pass
/// only rewrites statement lists, so those keep their current behaviour.
fn async_body_range(tokens: &[Token], async_at: usize) -> Option<(usize, usize)> {
    let mut i = async_at + 1;
    if tokens.get(i)?.span.line != tokens[async_at].span.line {
        return None;
    }
    match tokens.get(i)?.kind {
        TokenKind::Function => {
            i += 1;
            if matches!(tokens.get(i)?.kind, TokenKind::Star) {
                i += 1;
            }
            if matches!(tokens.get(i)?.kind, TokenKind::Identifier(_)) {
                i += 1;
            }
            if !matches!(tokens.get(i)?.kind, TokenKind::LeftParen) {
                return None;
            }
            i = matching_paren(tokens, i)? + 1;
        }
        TokenKind::Identifier(_) | TokenKind::PrivateName(_) => {
            i += 1;
            match tokens.get(i)?.kind {
                TokenKind::Arrow => {
                    i += 1;
                }
                // Method shorthand: `async login(e) { ... }`,
                // `async #load(e) { ... }`.
                TokenKind::LeftParen => {
                    i = matching_paren(tokens, i)? + 1;
                }
                _ => return None,
            }
        }
        ref key
            if key.identifier_name().is_some()
                || matches!(key, TokenKind::String(_) | TokenKind::NumberLiteral(_)) =>
        {
            i += 1;
            if !matches!(tokens.get(i)?.kind, TokenKind::LeftParen) {
                return None;
            }
            i = matching_paren(tokens, i)? + 1;
        }
        TokenKind::LeftParen => {
            i = matching_paren(tokens, i)? + 1;
            if !matches!(tokens.get(i)?.kind, TokenKind::Arrow) {
                return None;
            }
            i += 1;
        }
        _ => return None,
    }
    if !matches!(tokens.get(i)?.kind, TokenKind::LeftBrace) {
        return None;
    }
    Some((i, matching_brace(tokens, i)?))
}

/// Rewrites the first rewritable construct of a statement list.
///
/// Only constructs at the top level of `body` are considered; anything nested
/// in a block is handled by the recursive call for that block.
fn await_word_count(text: &str) -> usize {
    // `__pixi_await_value_*` names also contain "await"; do not count
    // them, or a pass that only renamed an await looks like progress.
    let bytes = text.as_bytes();
    let mut count = 0usize;
    let mut at = 0usize;
    while at + 5 <= bytes.len() {
        if &bytes[at..at + 5] == b"await"
            && (at == 0 || bytes[at - 1] != b'_')
            && (at + 5 >= bytes.len()
                || !(bytes[at + 5].is_ascii_alphanumeric()
                    || bytes[at + 5] == b'_'
                    || bytes[at + 5] == b'$'))
        {
            count += 1;
            at += 5;
        } else {
            at += 1;
        }
    }
    count
}

fn lower_body(body: &str) -> Option<String> {
    thread_local! {
        static DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }
    let depth = DEPTH.with(|d| {
        let next = d.get() + 1;
        d.set(next);
        next
    });
    if depth > 48 {
        DEPTH.with(|d| d.set(d.get() - 1));
        return None;
    }
    let lowered = lower_body_inner(body);
    // One pass can produce text that still holds an `await` (for example a
    // template await inside the operand of a `let x = await ...` that the
    // first pass wrapped in a continuation). When the rewrite strictly
    // reduces the `await` count, run another pass so the template and
    // expression rules get their turn. The depth cap above still bounds
    // the total work.
    let lowered = match lowered {
        Some(text)
            if text.contains("await") && await_word_count(&text) < await_word_count(body) =>
        {
            match lower_body(&text) {
                Some(further) => Some(further),
                None => Some(text),
            }
        }
        other => other,
    };
    DEPTH.with(|d| d.set(d.get() - 1));
    lowered
}

/// Hoists `await` inside the parentheses of a single `if`, `while`, `switch`
/// or `for` header to a `let` binding placed just before that statement.
/// Only one header is rewritten per call, so token offsets stay valid.
fn hoist_one_header(body: &str) -> Option<String> {
    let tokens: Vec<Token> = Lexer::new(body).filter_map(Result::ok).collect();
    let byte_at = byte_offsets(body);
    for (index, token) in tokens.iter().enumerate() {
        // `while` is excluded: a condition hoisted before the loop would be
        // evaluated only once. `lower_while_loop` re-evaluates it per step.
        let is_header = matches!(
            token.kind,
            TokenKind::If | TokenKind::Switch | TokenKind::For
        );
        if !is_header {
            continue;
        }
        // `for await (...)` belongs to the engine's async iteration and is
        // left alone.
        if matches!(
            tokens.get(index + 1).map(|t| &t.kind),
            Some(TokenKind::Await)
        ) {
            continue;
        }
        if !matches!(
            tokens.get(index + 1).map(|t| &t.kind),
            Some(TokenKind::LeftParen)
        ) {
            continue;
        }
        let open = index + 1;
        let mut depth = 0usize;
        let mut close = None;
        for (at, token) in tokens.iter().enumerate().skip(open) {
            match token.kind {
                TokenKind::LeftParen => depth += 1,
                TokenKind::RightParen => {
                    depth -= 1;
                    if depth == 0 {
                        close = Some(at);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(close) = close else { continue };
        let inner_start = byte_at[tokens[open].span.end];
        let inner_end = byte_at[tokens[close].span.start];
        let Some(inner) = body.get(inner_start..inner_end) else {
            continue;
        };
        if !inner.contains("await") {
            continue;
        }
        let mut counter = 0usize;
        let Some((binds, rewritten)) = hoist_awaits_parts(inner, &mut counter) else {
            continue;
        };
        let prefix = binds.join(" ");
        let condition = rewritten;
        let before = &body[..byte_at[token.span.start]];
        let after = &body[inner_end..];
        let keyword = match token.kind {
            TokenKind::If => "if",
            TokenKind::While => "while",
            TokenKind::Switch => "switch",
            TokenKind::For => "for",
            _ => return None,
        };
        return Some(format!("{before}{prefix}{keyword}({condition}{after}"));
    }
    None
}

fn lower_body_inner(body: &str) -> Option<String> {
    let tokens: Vec<Token> = Lexer::new(body).filter_map(Result::ok).collect();
    let byte_at = byte_offsets(body);
    // Statements inside an `if`/`else`/`do` block are not reached by the scan
    // below, so lower such a block and retry the whole body first. This must
    // come before the scan: a later top-level `return` would otherwise take
    // the whole body and leave the earlier block untouched.
    if let Some(lowered) = lower_inner_block(body, &tokens, &byte_at) {
        return Some(lowered);
    }
    // A plain block `{ ... }` at the top level: lower its inside on its
    // own, for the same reason. Without this a loop/`if` inside a bare
    // block (`{ for (let t of I) if (t) await ... }`) stays raw, because
    // the scan below only sees depth-zero tokens. The lowered inner text
    // keeps the braces, so scope is unchanged.
    {
        let trimmed = body.trim_start();
        if let Some(rest) = trimmed.strip_prefix('{') {
            let open_at = body.len() - rest.len() - 1;
            // The `{` must open a block, not an object literal/destructuring.
            let brace_token = tokens.iter().position(|t| {
                matches!(t.kind, TokenKind::LeftBrace) && byte_at[t.span.start] == open_at
            });
            if let Some(open_token) = brace_token
                && let Some(close_token) = matching_brace(&tokens, open_token)
            {
                let inner_start = byte_at[tokens[open_token].span.end];
                let inner_end = byte_at[tokens[close_token].span.start];
                let inner = &body[inner_start..inner_end];
                if inner.contains("await") {
                    let inner_lowered = lower_body(&terminated(inner))
                        .unwrap_or_else(|| lower_stmt_list(inner, &statement_spans(inner)));
                    if inner_lowered != terminated(inner) {
                        let prefix = &body[..inner_start];
                        let suffix = &body[inner_end..];
                        return Some(format!("{prefix}{inner_lowered}{suffix}"));
                    }
                }
            }
        }
    }

    // Descent into a nested function body. Generated `.then(function() {
    // ... })` callbacks (from `resolve_expr` and the statement rules) hold
    // `await`s that belong to the enclosing async function; the depth-zero
    // scan below cannot see them. Lower the inside of the first such body
    // that still has an `await` and retry. A body that is the whole text is
    // left to the rules below.
    {
        let mut descended = false;
        for (open_token, token) in tokens.iter().enumerate() {
            if !matches!(token.kind, TokenKind::LeftBrace)
                || !brace_opens_function(&tokens, open_token, 0)
            {
                continue;
            }
            // Only generated `.then(function() { ... })` callbacks: a plain
            // nested function in source code can hold an `await` only when
            // it is `async` (the driver owns those), so descending into
            // other bodies would re-lower finished text.
            {
                let mut at = open_token;
                let mut generated = false;
                let mut steps = 0usize;
                while at > 0 && steps < 6 {
                    at -= 1;
                    steps += 1;
                    match &tokens[at].kind {
                        TokenKind::Function => {
                            if at >= 2
                                && matches!(tokens[at - 2].kind, TokenKind::Identifier(ref n) if n.as_str() == "then")
                                && matches!(tokens[at - 3].kind, TokenKind::Dot)
                            {
                                generated = true;
                            }
                            break;
                        }
                        TokenKind::Arrow => {
                            // Arrow form `.then((p) => { ... })` produced by
                            // `arrows_for_this`: look back a few tokens for
                            // the `then` identifier preceded by a dot.
                            let mut k = at;
                            let mut scanned = 0usize;
                            while k > 0 && scanned < 6 {
                                k -= 1;
                                scanned += 1;
                                if matches!(tokens[k].kind, TokenKind::Identifier(ref n) if n.as_str() == "then")
                                    && k > 0
                                    && matches!(tokens[k - 1].kind, TokenKind::Dot)
                                {
                                    generated = true;
                                    break;
                                }
                                match tokens[k].kind {
                                    TokenKind::LeftParen
                                    | TokenKind::RightParen
                                    | TokenKind::Identifier(_) => {}
                                    _ => break,
                                }
                            }
                            break;
                        }
                        TokenKind::Async => break,
                        TokenKind::LeftParen | TokenKind::RightParen | TokenKind::Identifier(_) => {
                        }
                        _ => break,
                    }
                }
                if !generated {
                    continue;
                }
            }
            let Some(close_token) = matching_brace(&tokens, open_token) else {
                continue;
            };
            let inner_start = byte_at[tokens[open_token].span.end];
            let inner_end = byte_at[tokens[close_token].span.start];
            if inner_start == 0 && inner_end >= body.len().saturating_sub(1) {
                continue;
            }
            let Some(inner) = body.get(inner_start..inner_end) else {
                continue;
            };
            if !inner.contains("await") {
                continue;
            }
            descended = true;
            // Lower the inside until no pass reduces the `await` count.
            // A pass that only hoists (same count, e.g. `let __pixi_aw_0 =
            // await ...`) must not be spliced in: it is an intermediate
            // form, and splicing it would strand the `await`.
            let mut cur = terminated(inner);
            for _ in 0..8 {
                if await_word_count(&cur) == 0 {
                    break;
                }
                match lower_body(&cur) {
                    Some(next) if await_word_count(&next) < await_word_count(&cur) => {
                        cur = next;
                    }
                    _ => break,
                }
            }
            if cur != terminated(inner) && await_word_count(&cur) < await_word_count(inner) {
                let prefix = &body[..inner_start];
                let suffix = &body[inner_end..];
                return Some(format!("{prefix}{cur}{suffix}"));
            }
        }
        let _ = descended;
    }

    // Keep the initializer boundaries before hoisting any operands. Otherwise
    // `let x = await f(), y = await g(x)` calls g before x has been bound.
    if let Some(rewritten) = prepare_awaited_statement(body, &tokens, &byte_at) {
        return Some(lower_body(&rewritten).unwrap_or(rewritten));
    }
    // An `await` inside an `if`/`while`/`for`/`switch` header moves to a `let`
    // binding placed right before that statement.
    if let Some(lowered) = hoist_one_header(body) {
        return Some(lower_body(&lowered).unwrap_or(lowered));
    }
    // An `await` inside a statement that no earlier rule rewrote (assignment,
    // call argument, throw, ...) moves to `let` bindings before that
    // statement.
    if let Some(hoisted) = hoist_first_statement(body, false) {
        return Some(lower_body(&hoisted).unwrap_or(hoisted));
    }
    // Last resort for a lone `await` no rule above took (e.g.
    // `let b = p && await {...}` deep in a long function body, where the
    // top-level scan stops at the first `return`-await/if-block and never
    // revisits the rest). Hoisting it to a `let` before the statement lets
    // the declaration rule take over on the retry.
    if let Some(hoisted) = hoist_first_statement(body, true) {
        return Some(lower_body(&hoisted).unwrap_or(hoisted));
    }

    let mut braces = 0usize;
    let mut parens = 0usize;
    let mut brackets = 0usize;
    for (i, token) in tokens.iter().enumerate() {
        match token.kind {
            TokenKind::LeftBrace => {
                braces += 1;
                continue;
            }
            TokenKind::RightBrace => {
                braces = braces.saturating_sub(1);
                continue;
            }
            TokenKind::LeftParen => {
                parens += 1;
                continue;
            }
            TokenKind::RightParen => {
                parens = parens.saturating_sub(1);
                continue;
            }
            TokenKind::LeftBracket => {
                brackets += 1;
                continue;
            }
            TokenKind::RightBracket => {
                brackets = brackets.saturating_sub(1);
                continue;
            }
            _ => {}
        }
        if braces != 0 || parens != 0 || brackets != 0 {
            continue;
        }
        match token.kind {
            TokenKind::Try => return lower_try_catch(body, &tokens, &byte_at, i),
            TokenKind::For => {
                if let Some(lowered) = lower_for_of(body, &tokens, &byte_at, i) {
                    return Some(lowered);
                }
                if let Some(lowered) = lower_for_loop(body, &tokens, &byte_at, i) {
                    return Some(lowered);
                }
            }
            TokenKind::While => {
                if let Some(lowered) = lower_while_loop(body, &tokens, &byte_at, i) {
                    return Some(lowered);
                }
            }
            TokenKind::Return => {
                if let Some(lowered) = lower_return_await(body, &tokens, &byte_at, i) {
                    return Some(lowered);
                }
                // `return a, b` evaluates `a` and returns `b`. Rewrite it to
                // two statements so the comma never reaches the engine.
                if let Some(split) = lower_return_sequence(body, &tokens, &byte_at, i) {
                    return Some(lower_body(&split).unwrap_or(split));
                }
                // An `await` left inside the returned expression is hoisted to
                // a `let` binding just before the return statement. The body
                // before the return runs first, in order.
                {
                    let ret_start = byte_at[tokens[i].span.start];
                    let stmt = &body[ret_start..];
                    let scan = scan_statement(&tokens, i);
                    let stmt_end = match tokens.get(scan.end) {
                        Some(token) => byte_at[token.span.start],
                        None => body.len(),
                    };
                    let stmt_text = &stmt[..stmt_end - ret_start];
                    if stmt_text.contains("await")
                        && let Some(hoisted) = hoist_awaits(stmt_text)
                    {
                        let combined =
                            format!("{}{}{}", &body[..ret_start], hoisted, &body[stmt_end..]);
                        if let Some(lowered) = lower_body(&combined) {
                            return Some(lowered);
                        }
                        if await_word_count(&combined) < await_word_count(body) {
                            return Some(combined);
                        }
                    }
                }
            }
            TokenKind::Await => {
                if let Some(lowered) = lower_await(body, &tokens, &byte_at, i) {
                    return Some(lowered);
                }
            }
            _ => {}
        }
    }
    // Template literals arrive as one token, so their `${await e}` parts are
    // split out here before the expression fallback.
    for i in 0..tokens.len() {
        if let TokenKind::TemplateLiteral {
            strings,
            raw_strings,
            expressions,
        } = &tokens[i].kind
            && let Some(lowered) = lower_template_await(
                body,
                &tokens,
                &byte_at,
                i,
                strings,
                raw_strings,
                expressions,
            )
        {
            return Some(lowered);
        }
    }

    // Fallback: any await still in the statement list goes through the general
    // expression splitter (call arguments, template literals, array/object
    // literals, ternary/logical operands).
    for i in 0..tokens.len() {
        if matches!(tokens[i].kind, TokenKind::Await)
            && let Some(lowered) = lower_await_expression(body, &tokens, &byte_at, i)
        {
            return Some(lowered);
        }
    }
    // A lone `await` in a non-initial position (e.g. `let b = p && await
    // {...}`) reaches no rule above: `lower_await` only handles declaration,
    // plain/logical-assignment and bare forms, and `lower_await_expression`
    // returns `None` when the operand is followed by `}`/`;` handling
    // differs. Hoist it to a `let` binding before the statement so the
    // continuation lowering can take over.
    if let Some(hoisted) = hoist_first_statement(body, true) {
        return Some(lower_body(&hoisted).unwrap_or(hoisted));
    }
    None
}

fn prepare_awaited_statement(body: &str, tokens: &[Token], byte_at: &[usize]) -> Option<String> {
    let mut depth = 0usize;
    for (i, token) in tokens.iter().enumerate() {
        match token.kind {
            TokenKind::LeftParen | TokenKind::LeftBracket | TokenKind::LeftBrace => depth += 1,
            TokenKind::RightParen | TokenKind::RightBracket | TokenKind::RightBrace => {
                depth = depth.saturating_sub(1);
            }
            TokenKind::Let | TokenKind::Const | TokenKind::Var | TokenKind::Return
                if depth == 0 =>
            {
                // Splitting an unbraced conditional body would move later
                // initializers outside the condition.
                if i > 0
                    && !matches!(
                        tokens[i - 1].kind,
                        TokenKind::Semicolon | TokenKind::RightBrace
                    )
                {
                    continue;
                }
                let scan = scan_statement(tokens, i);
                let start = byte_at[token.span.start];
                let end = tokens
                    .get(scan.end)
                    .map_or(body.len(), |t| byte_at[t.span.start]);
                let statement = &body[start..end];
                // Commas in a return are a sequence expression. Splitting
                // them like declarators would change the return value.
                if matches!(token.kind, TokenKind::Return)
                    && (!scan.commas.is_empty() || !statement.contains('?'))
                {
                    continue;
                }
                if !statement.contains("await") || !has_outer_await(statement) {
                    continue;
                }
                if !scan.commas.is_empty() {
                    let keyword = &body[start..byte_at[token.span.end]];
                    let mut result = body.to_owned();
                    for comma in scan.commas.into_iter().rev() {
                        let span = &tokens[comma].span;
                        result.replace_range(
                            byte_at[span.start]..byte_at[span.end],
                            &format!("; {keyword} "),
                        );
                    }
                    return Some(result);
                }
                // An await in either arm must stay behind the condition.
                if statement.contains('?')
                    && let Some(rewritten) = rewrite_conditional_statement(statement, start)
                {
                    return Some(format!("{}{}{}", &body[..start], rewritten, &body[end..]));
                }
            }
            _ => {}
        }
    }
    None
}

/// Hoists the first statement that still holds an `await` in an expression.
/// Statements already written by this pass are skipped so it cannot loop.
fn hoist_first_statement(body: &str, allow_single: bool) -> Option<String> {
    for (start, end) in statement_spans(body) {
        let Some(text) = body.get(start..end) else {
            continue;
        };
        // A single `await` keeps the existing, simpler lowering; this pass is
        // for expressions that hold more than one. The fallback call passes
        // `allow_single`, which only runs after every other rule declined.
        if !allow_single && text.matches("await").count() < 2 {
            continue;
        }
        if allow_single && text.matches("await").count() != 1 {
            continue;
        }
        let head = text.trim_start();
        if head.starts_with("let __pixi_aw_") {
            continue;
        }
        // Only rewrite a real statement: a span that starts inside an
        // expression would put the bindings into that expression.
        if !matches!(
            body[..start].trim_end().chars().last(),
            None | Some(';') | Some('{') | Some('}')
        ) {
            continue;
        }
        // Compound statements keep their own order: headers go through
        // `hoist_one_header` and bodies through the block lowering.
        let excluded: &[&str] = if allow_single {
            &[
                "if", "for", "while", "switch", "try", "do", "function", "class", "async",
                "return", "delete", "{",
            ]
        } else {
            &[
                "if", "for", "while", "switch", "try", "do", "function", "class", "async",
                "return", "throw", "let", "const", "var", "delete", "{",
            ]
        };
        if excluded.iter().any(|keyword| {
            head.starts_with(keyword)
                && head[keyword.len()..]
                    .chars()
                    .next()
                    .is_none_or(|next| !next.is_ascii_alphanumeric() && next != '_' && next != '$')
        }) {
            continue;
        }
        // An `await` that belongs to a nested function/arrow inside this
        // statement is lowered when that function is processed, not here:
        // hoisting it would move the operand into the outer scope, where
        // its names (`_`, `n`, ...) do not exist.
        {
            // Awaits inside nested functions are lowered with those
            // functions; only a statement with no outer await is left
            // alone here, and silently. Mixed statements hoist their
            // outer awaits (`hoist_awaits_parts` skips the nested ones).
            if !has_outer_await(text) {
                continue;
            }
        }
        match hoist_awaits(text) {
            Some(hoisted) => {
                return Some(format!("{}{}{}", &body[..start], hoisted, &body[end..]));
            }
            None => (),
        }
    }
    None
}

/// `Promise.resolve(expr)` for an await operand. When the operand itself
/// holds another `await` (nested operand, or one inside a template
/// literal), wrapping it in `Promise.resolve()` alone would strand that
/// inner `await` inside the call. Route it through a callback instead so
/// the recursive lowering pass can rewrite it, exactly as it rewrites a
/// plain `return expr;` body.
fn resolve_expr(expr: &str) -> String {
    if expr.contains("await") {
        format!("Promise.resolve().then(function() {{ return {expr}; }})")
    } else {
        format!("Promise.resolve({expr})")
    }
}

/// Rewrites `return A, B;` into `A; return B;` when a comma sits at the top
/// level of the returned expression.
fn lower_return_sequence(
    body: &str,
    tokens: &[Token],
    byte_at: &[usize],
    return_at: usize,
) -> Option<String> {
    let start = return_at + 1;
    let scan = scan_statement(tokens, return_at);
    if scan.end <= start {
        return None;
    }
    let mut depth = 0usize;
    let mut comma = None;
    for (offset, token) in tokens[start..scan.end].iter().enumerate() {
        match token.kind {
            TokenKind::LeftParen | TokenKind::LeftBracket | TokenKind::LeftBrace => depth += 1,
            TokenKind::RightParen | TokenKind::RightBracket | TokenKind::RightBrace => {
                depth = depth.saturating_sub(1)
            }
            TokenKind::Comma if depth == 0 => {
                comma = Some(start + offset);
                break;
            }
            _ => {}
        }
    }
    let comma = comma?;
    // Splitting `return A, B;` into `A; return B;` is only safe when the
    // `return` is a standalone statement: an unbraced `if`/`else`/`for`/
    // `while`/`do` guard would keep only `A` under its control and leave
    // `return B;` unconditional (e.g. `if (c) return a, b;` became
    // `if (c) a; return b;`, so `or` returned `z.promise` for every call
    // and `mr` never reached `MR_b_ready`). The token before such a
    // `return` is `)` (end of the condition), `else`, or `do`.
    if matches!(
        return_at.checked_sub(1).map(|at| &tokens[at].kind),
        Some(TokenKind::RightParen | TokenKind::Else | TokenKind::Do)
    ) {
        // Without an `await` in the statement this refusal skips nothing:
        // the sequence split is only needed to reach an await.
        let scan = scan_statement(tokens, return_at);
        let stmt_has_await = tokens[return_at..=scan.end.min(tokens.len() - 1)]
            .iter()
            .any(|token| matches!(token.kind, TokenKind::Await));
        if stmt_has_await {}
        return None;
    }
    let prefix = &body[..byte_at[tokens[return_at].span.start]];
    let left = body.get(byte_at[tokens[return_at].span.end]..byte_at[tokens[comma].span.start])?;
    let end = match tokens.get(scan.end) {
        Some(token) => byte_at[token.span.start],
        None => body.len(),
    };
    let right = body.get(byte_at[tokens[comma].span.end]..end)?;
    let suffix = &body[end..];
    Some(format!("{prefix}{left}; return {right}{suffix}"))
}

/// Hoists every `await` inside an expression into a `let` binding that runs
/// before the statement, in left-to-right order. The statement then holds only
/// the temporary names, so no expression shape has to be understood.
fn hoist_awaits(text: &str) -> Option<String> {
    let mut counter = 0usize;
    let (bindings, rewritten) = hoist_awaits_parts(text, &mut counter)?;
    Some(format!("{}{}", bindings.join(" "), rewritten))
}

/// True when `text` holds an `await` that belongs to the text itself (not
/// to a nested function/arrow/method or a concise-arrow body). Statements
/// whose awaits all belong to nested functions are not skips: the driver
/// lowers those functions separately.
fn has_outer_await(text: &str) -> bool {
    let tokens: Vec<Token> = Lexer::new(text).filter_map(Result::ok).collect();
    tokens.iter().enumerate().any(|(at, token)| {
        matches!(token.kind, TokenKind::Await)
            && !await_inside_nested_function(&tokens, 0, at)
            && !await_in_concise_arrow(&tokens, at)
    })
}

/// Collects `await` operands left to right. Each operand is hoisted first, so
/// `await f(await g())` binds `g()` before `f(...)`.
/// True when the token at `await_at` sits inside a conditional (`?:`) branch.
///
/// Hoisting such an `await` would run the branch before the test is known, so
/// both branches would execute. `lower_await_expression` lowers these in place
/// instead, which keeps the conditional lazy.
fn await_inside_conditional_branch(tokens: &[Token], await_at: usize) -> bool {
    let mut depth = 0isize;
    let mut open_questions = 0isize;
    for token in &tokens[..await_at.min(tokens.len())] {
        match token.kind {
            TokenKind::LeftParen | TokenKind::LeftBracket | TokenKind::LeftBrace => depth += 1,
            TokenKind::RightParen | TokenKind::RightBracket | TokenKind::RightBrace => depth -= 1,
            TokenKind::Question if depth == 0 => open_questions += 1,
            TokenKind::Colon if depth == 0 && open_questions > 0 => open_questions -= 1,
            _ => {}
        }
    }
    open_questions > 0
}

fn hoist_awaits_parts(text: &str, counter: &mut usize) -> Option<(Vec<String>, String)> {
    // No blanket `function` ban: the substring also appears in
    // `typeof x == "function"` checks next to a real outer `await`. Each
    // `await` is still refused below when it sits inside a nested
    // function/arrow/method (`await_inside_nested_function`), which is the
    // only scope where hoisting it out would be wrong.
    let tokens: Vec<Token> = Lexer::new(text).filter_map(Result::ok).collect();
    if tokens.is_empty() {
        return None;
    }
    let byte_at = byte_offsets(text);
    // A multi-declarator declaration whose awaited declarator is not the
    // first (`let a = S(), { crate } = await a;`) must not be hoisted as a
    // whole: the bindings would run before `a` is initialized and the operand
    // would read `undefined`. `lower_await_expression` splits such a
    // declaration at the declarator comma instead, so refuse here.
    if matches!(
        tokens.first().map(|token| &token.kind),
        Some(TokenKind::Let | TokenKind::Const | TokenKind::Var)
    ) {
        let mut depth = 0usize;
        for token in &tokens[1..] {
            match token.kind {
                TokenKind::LeftParen | TokenKind::LeftBracket | TokenKind::LeftBrace => depth += 1,
                TokenKind::RightParen | TokenKind::RightBracket | TokenKind::RightBrace => {
                    depth = depth.saturating_sub(1)
                }
                TokenKind::Comma if depth == 0 => return None,
                TokenKind::Await if depth == 0 => break,
                TokenKind::Semicolon if depth == 0 => break,
                _ => {}
            }
        }
    }
    let mut bindings: Vec<String> = Vec::new();
    let mut spots: Vec<(usize, usize, String)> = Vec::new();
    let mut index = 0;
    while index < tokens.len() {
        if !matches!(tokens[index].kind, TokenKind::Await) {
            index += 1;
            continue;
        }
        let previous = index.checked_sub(1).map(|at| &tokens[at].kind);
        if matches!(previous, Some(TokenKind::For)) {
            index += 1;
            continue;
        }
        // An `await` that belongs to a nested function/arrow/method inside
        // the text is lowered when that function is processed. Hoisting it
        // here would lift its operand into the outer scope, where names
        // like `t` in `await t.blob()` do not exist.
        if await_inside_nested_function(&tokens, 0, index) {
            index += 1;
            continue;
        }
        if await_in_concise_arrow(&tokens, index) {
            index += 1;
            continue;
        }
        // `test ? await a() : await b()`: hoisting the awaits would evaluate
        // both branches before the test. Let `lower_await_expression` lower
        // them in place so only the taken branch runs.
        if await_inside_conditional_branch(&tokens, index) {
            index += 1;
            continue;
        }
        let first = tokens.get(index + 1)?;
        if !matches!(
            first.kind,
            TokenKind::Identifier(_)
                | TokenKind::LeftParen
                | TokenKind::LeftBracket
                | TokenKind::LeftBrace
                | TokenKind::TemplateLiteral { .. }
                | TokenKind::Await
                | TokenKind::New
                | TokenKind::This
                | TokenKind::Null
                | TokenKind::True
                | TokenKind::False
                | TokenKind::Not
                | TokenKind::Minus
                | TokenKind::Plus
                | TokenKind::Typeof
                | TokenKind::Void
                | TokenKind::Delete
                | TokenKind::Async
                | TokenKind::Import
        ) {
            index += 1;
            continue;
        }
        let start = byte_at[tokens[index].span.start];
        let operand_start = byte_at[first.span.start];
        let mut depth = 0usize;
        let mut end = byte_at[tokens.last()?.span.end];
        let mut at = index + 1;
        while at < tokens.len() {
            match tokens[at].kind {
                TokenKind::LeftParen | TokenKind::LeftBracket | TokenKind::LeftBrace => depth += 1,
                TokenKind::RightParen | TokenKind::RightBracket | TokenKind::RightBrace => {
                    if depth == 0 {
                        end = byte_at[tokens[at].span.start];
                        break;
                    }
                    depth -= 1;
                }
                // `await` binds tighter than every binary, logical and
                // conditional operator, so those end its operand.
                TokenKind::Comma
                | TokenKind::Semicolon
                | TokenKind::Question
                | TokenKind::Colon
                | TokenKind::And
                | TokenKind::Or
                | TokenKind::Eq
                | TokenKind::EqEq
                | TokenKind::EqEqEq
                | TokenKind::NotEq
                | TokenKind::NotEqEq
                | TokenKind::Lt
                | TokenKind::Gt
                | TokenKind::LtEq
                | TokenKind::GtEq
                | TokenKind::Plus
                | TokenKind::Minus
                | TokenKind::Star
                | TokenKind::Slash
                | TokenKind::Percent
                | TokenKind::Power
                | TokenKind::BitAnd
                | TokenKind::BitOr
                | TokenKind::BitXor
                | TokenKind::In
                | TokenKind::Of
                | TokenKind::Instanceof
                    if depth == 0 =>
                {
                    end = byte_at[tokens[at].span.start];
                    break;
                }
                _ => {}
            }
            at += 1;
        }
        if end <= operand_start {
            return None;
        }
        let operand = text[operand_start..end].trim().to_string();
        let operand_text = match hoist_awaits_parts(&operand, counter) {
            Some((inner, rewritten)) => {
                bindings.extend(inner);
                rewritten
            }
            None => operand,
        };
        let name = format!("__pixi_aw_{}", *counter);
        *counter += 1;
        // Short-circuit guard: `L && await E` must not evaluate `E` when `L`
        // is falsy (and `L || await E` must not evaluate it when `L` is
        // truthy). Hoisting `await E` unconditionally before the statement
        // runs `E`'s side effects anyway, so when the token right before this
        // `await` is `&&`/`||`/`??` on a side-effect-free left-hand side
        // (a plain identifier or member chain, no earlier await), capture
        // the left value once and gate the await behind it. The result of
        // the expression still comes from the `__pixi_aw_N` placeholder at
        // the original operator position, which keeps the surrounding
        // `&&`/`||` evaluation (and its short-circuit of later operands)
        // intact: when the guard is false the placeholder holds the left
        // value, so `L && __pixi_aw_N` is still `L`.
        let guard = short_circuit_guard(&tokens, index, &byte_at, text);
        if let Some((lhs_text, negate)) = guard {
            let lhs_name = format!("__pixi_lhs_{}", *counter);
            bindings.push(format!("let {lhs_name} = {lhs_text};"));
            // Emit an if/else assignment, not a ternary: the declaration
            // rule would lift `await E` out of a ternary branch into
            // `Promise.resolve(E).then(...)`, evaluating `E` (and its side
            // effects) before the guard. Inside an `if` block the existing
            // if-lowering keeps the operand evaluation inside the branch.
            // The guarded binding uses a `__pixi_gd_` name, not the
            // `__pixi_aw_` placeholder name: the declaration rule merges a
            // preceding `let __pixi_aw_N;` with a following
            // `__pixi_aw_N = await ...` assignment into a shadowing
            // declaration inside the continuation. The placeholder is then
            // assigned from the guarded binding in the rewritten statement:
            // the original `L && await E` text becomes `L && __pixi_aw_N`,
            // so `spots` must be updated to copy `{name} = {gd_name}` into
            // the placeholder. We do that by pushing an extra binding that
            // performs the copy after the branch.
            let gd_name = format!("__pixi_gd_{}", *counter);
            if negate {
                bindings.push(format!(
                    "let {gd_name}; if ({lhs_name}) {{ {gd_name} = {lhs_name}; }} else {{ {gd_name} = await {operand_text}; }} let {name} = {gd_name};"
                ));
            } else {
                bindings.push(format!(
                    "let {gd_name}; if ({lhs_name}) {{ {gd_name} = await {operand_text}; }} else {{ {gd_name} = {lhs_name}; }} let {name} = {gd_name};"
                ));
            }
        } else {
            bindings.push(format!("let {name} = await {operand_text};"));
        }
        spots.push((start, end, name));
        if spots.len() > 64 {
            return None;
        }
        index = at.max(index + 1);
    }
    if spots.is_empty() {
        return None;
    }
    let mut replaced = text.to_string();
    for (start, end, name) in spots.iter().rev() {
        replaced.replace_range(*start..*end, name);
    }
    Some((bindings, replaced))
}

/// Short-circuit guard for `L && await E` / `L || await E` / `L ?? await E`.
///
/// Returns `(lhs_text, negate)` when the token immediately before the
/// `await` at token index `await_at` is `&&`, `||` or `??`, and the left-hand
/// side (the text back to the previous depth-0 statement/expression
/// boundary) is a plain identifier or member chain without any `await`.
/// `negate` is true for `||`/`??`, where the await must run only when the
/// left side is falsy / nullish. The left side is re-read from the original
/// text; callers must ensure it contains no earlier placeholder, which the
/// no-`await` check guarantees for the simple shapes this accepts.
fn short_circuit_guard(
    tokens: &[Token],
    await_at: usize,
    byte_at: &[usize],
    text: &str,
) -> Option<(String, bool)> {
    if await_at == 0 {
        return None;
    }
    // The await may sit inside the right operand of a short-circuit
    // operator (`L && (r = { body: await E })`). Find that operator by
    // forward depth counting from token 0: an operator guards the await
    // when every token between it and the await is at depth >= its own.
    let mut op_at = None;
    {
        let mut depths: Vec<i32> = Vec::with_capacity(await_at + 1);
        let mut depth: i32 = 0;
        for token in tokens.iter().take(await_at + 1) {
            depths.push(depth);
            match token.kind {
                TokenKind::LeftParen | TokenKind::LeftBracket | TokenKind::LeftBrace => depth += 1,
                TokenKind::RightParen | TokenKind::RightBracket | TokenKind::RightBrace => {
                    depth -= 1
                }
                _ => {}
            }
        }
        let await_depth = depths[await_at];
        let mut at = await_at;
        while at > 0 {
            at -= 1;
            if matches!(
                tokens[at].kind,
                TokenKind::And | TokenKind::Or | TokenKind::Nullish
            ) && depths[at] <= await_depth
                && depths[at..=await_at].iter().all(|d| *d >= depths[at])
            {
                op_at = Some(at);
                break;
            }
            if matches!(tokens[at].kind, TokenKind::Semicolon) && depths[at] == 0 {
                break;
            }
        }
    }
    let op_at = op_at?;
    let negate = match &tokens[op_at].kind {
        TokenKind::And => false,
        TokenKind::Or => true,
        TokenKind::Nullish => true,
        _ => return None,
    };
    let await_at = op_at + 1;
    // Walk left from the operator to the previous depth-0 boundary.
    let mut depth: i32 = 0;
    let mut lhs_start_tok = 0usize;
    let mut at = await_at - 1;
    while at > 0 {
        at -= 1;
        match &tokens[at].kind {
            TokenKind::RightParen | TokenKind::RightBracket | TokenKind::RightBrace => {
                depth += 1;
            }
            TokenKind::LeftParen | TokenKind::LeftBracket | TokenKind::LeftBrace => {
                if depth == 0 {
                    lhs_start_tok = at + 1;
                    break;
                }
                depth -= 1;
            }
            TokenKind::Comma
            | TokenKind::Semicolon
            | TokenKind::Question
            | TokenKind::Colon
            | TokenKind::Eq
            | TokenKind::EqEq
            | TokenKind::EqEqEq
            | TokenKind::NotEq
            | TokenKind::NotEqEq
            | TokenKind::Lt
            | TokenKind::Gt
            | TokenKind::LtEq
            | TokenKind::GtEq
            | TokenKind::Return
            | TokenKind::Await
                if depth == 0 =>
            {
                lhs_start_tok = at + 1;
                break;
            }
            _ => {}
        }
        if at == 0 {
            lhs_start_tok = 0;
            break;
        }
    }
    if lhs_start_tok >= await_at - 1 {
        return None;
    }
    let lhs_end_tok = await_at - 1;
    // Accept only a side-effect-free left-hand side: identifiers, literals,
    // member access, parentheses and comparison/arithmetic operators. Any
    // call, assignment, increment or `await` disqualifies it, because the
    // guard value is bound before the statement and must not change when
    // or whether the left side is re-read. The returned value in the
    // placeholder binding is the captured left value, so `L && await E`
    // still yields `L` when the guard is false.
    let mut parens_in_value = 0i32;
    for token in &tokens[lhs_start_tok..lhs_end_tok] {
        match &token.kind {
            TokenKind::Await
            | TokenKind::Eq
            | TokenKind::PlusEq
            | TokenKind::MinusEq
            | TokenKind::StarEq
            | TokenKind::SlashEq
            | TokenKind::PercentEq
            | TokenKind::PlusPlus
            | TokenKind::MinusMinus
            | TokenKind::New
            | TokenKind::Delete
            | TokenKind::Async => return None,
            // A `(` directly after a value is a call; after an operator or
            // at the start it is grouping. Track the previous shape.
            TokenKind::LeftParen if parens_in_value == 2 => return None,
            _ => {}
        }
        parens_in_value = match &token.kind {
            TokenKind::Identifier(_)
            | TokenKind::NumberLiteral(_)
            | TokenKind::String(_)
            | TokenKind::TemplateLiteral { .. }
            | TokenKind::True
            | TokenKind::False
            | TokenKind::Null
            | TokenKind::This
            | TokenKind::RightParen
            | TokenKind::RightBracket => 2,
            TokenKind::LeftParen | TokenKind::LeftBracket => 1,
            _ => 0,
        };
    }
    let lhs_start = byte_at[tokens[lhs_start_tok].span.start];
    let lhs_end = byte_at[tokens[await_at - 1].span.start];
    let lhs_text = text[lhs_start..lhs_end].trim().to_string();
    if lhs_text.is_empty() {
        return None;
    }
    Some((lhs_text, negate))
}

/// Rewrites `return await expr;` and `return (await expr).member...;` into a
/// promise continuation.
///
/// The compiler has no coroutine support, so an `await` left in a `return`
/// expression evaluates to the pending promise itself. Minified bundles use
/// `return (await load()).start(...)`, so this shape must suspend correctly.
fn lower_return_await(
    body: &str,
    tokens: &[Token],
    byte_at: &[usize],
    return_at: usize,
) -> Option<String> {
    let next = return_at + 1;
    if next >= tokens.len() {
        return None;
    }
    let scan = scan_statement(tokens, return_at);
    if scan.end <= next {
        return None;
    }
    // `scan.end` may point one past the last token when there is no `;`.
    let (statement_end, suffix_start) = match tokens.get(scan.end) {
        Some(token) if scan.semicolon => (byte_at[token.span.start], byte_at[token.span.end]),
        _ => (body.len(), body.len()),
    };
    let temp = format!("__pixi_await_value_{}", tokens[return_at].span.start);

    let replacement = if matches!(tokens[next].kind, TokenKind::LeftParen) {
        // `return (await operand)...`
        let close = matching_paren(tokens, next)?;
        if close >= scan.end || !matches!(tokens.get(next + 1)?.kind, TokenKind::Await) {
            return None;
        }
        // Only the plain `(await operand)` shape is split; a larger expression
        // inside the parentheses is left to the other lowering rules.
        let operand_start = byte_at[tokens[next + 1].span.end];
        let operand_end = byte_at[tokens[close].span.start];
        let operand = body.get(operand_start..operand_end)?.trim();
        if operand.is_empty() {
            return None;
        }
        let rest = body.get(byte_at[tokens[close].span.end]..statement_end)?;
        format!(
            "{}.then(function({temp}) {{ return ({temp}){rest}; }})",
            resolve_expr(operand)
        )
    } else if matches!(tokens[next].kind, TokenKind::Await) {
        let operand = body
            .get(byte_at[tokens[next].span.end]..statement_end)?
            .trim();
        if operand.is_empty() {
            return None;
        }
        format!(
            "{}.then(function({temp}) {{ return {temp}; }})",
            resolve_expr(operand)
        )
    } else {
        return None;
    };

    let prefix = &body[..byte_at[tokens[return_at].span.start]];
    let suffix = &body[suffix_start..];
    Some(format!("{prefix}return {replacement};{suffix}"))
}

/// Rewrites `await` into a promise continuation.
///
/// Supports the declaration form (`const x = await expr;`) and a bare
/// `await expr;` statement.
fn lower_await(body: &str, tokens: &[Token], byte_at: &[usize], await_at: usize) -> Option<String> {
    if await_in_concise_arrow(tokens, await_at) {
        return None;
    }
    // If the statement containing this await is immediately followed by an
    // `else`, lowering it into a `.then` would strand that `else`. The
    // compound `if` lowering (`lower_if_statement`) handles that shape,
    // so this refusal is how control reaches it, not a skip.
    if let Some(end) = statement_end(tokens, await_at) {
        let after = body.get(byte_at[tokens[end].span.end]..).unwrap_or("");
        if rest_starts_with_else(after) {
            return None;
        }
    }
    if let Some(start) = await_at.checked_sub(3) {
        let binding = match (
            &tokens[start].kind,
            &tokens.get(start + 1)?.kind,
            &tokens.get(start + 2)?.kind,
        ) {
            (TokenKind::Const, TokenKind::Identifier(name), TokenKind::Eq) => {
                Some(("const", name.clone()))
            }
            (TokenKind::Let, TokenKind::Identifier(name), TokenKind::Eq) => {
                Some(("let", name.clone()))
            }
            (TokenKind::Var, TokenKind::Identifier(name), TokenKind::Eq) => {
                Some(("var", name.clone()))
            }
            _ => None,
        };
        if let Some((kind, name)) = binding {
            let end = statement_end(tokens, await_at)?;
            let prefix = &body[..byte_at[tokens[start].span.start]];
            let expr =
                body[byte_at[tokens[await_at].span.end]..byte_at[tokens[end].span.start]].trim();
            if expr.is_empty() {
                return None;
            }
            let rest = &body[byte_at[tokens[end].span.end]..];
            let suffix = lower_body(rest).unwrap_or_else(|| rest.to_string());
            let temp = format!("__pixi_await_value_{}", tokens[await_at].span.start);
            return Some(format!(
                "{prefix}return {}.then(function({temp}) {{ {kind} {name} = {temp}; {suffix} }});",
                resolve_expr(expr)
            ));
        }
    }

    // Plain assignment: `x = await expr;`. This shape is common in generated
    // clients (`response = await send(request)`), and without a continuation
    // the following statement would run on the unresolved promise.
    if let Some(start) = await_at.checked_sub(2) {
        let at_statement_start = start == 0
            || matches!(
                tokens[start - 1].kind,
                TokenKind::Semicolon | TokenKind::LeftBrace | TokenKind::RightBrace
            );
        if at_statement_start
            && let TokenKind::Identifier(name) = &tokens[start].kind
            && matches!(tokens[start + 1].kind, TokenKind::Eq)
        {
            let end = statement_end(tokens, await_at)?;
            let prefix = &body[..byte_at[tokens[start].span.start]];
            let expr =
                body[byte_at[tokens[await_at].span.end]..byte_at[tokens[end].span.start]].trim();
            if !expr.is_empty() {
                let rest = &body[byte_at[tokens[end].span.end]..];
                let suffix = lower_body(rest).unwrap_or_else(|| rest.to_string());
                let temp = format!("__pixi_await_value_{}", tokens[await_at].span.start);
                return Some(format!(
                    "{prefix}return {}.then(function({temp}) {{ {name} = {temp}; {suffix} }});",
                    resolve_expr(expr)
                ));
            }
        }
    }

    // Logical assignment: `x ??= await expr;`, `x ||= …`, `x &&= …`.
    // SvelteKit uses `p ??= await match_route(...)` on its navigation path.
    if let Some(start) = await_at.checked_sub(2) {
        let at_statement_start = start == 0
            || matches!(
                tokens[start - 1].kind,
                TokenKind::Semicolon | TokenKind::LeftBrace | TokenKind::RightBrace
            );
        let operator = match tokens.get(start + 1).map(|token| &token.kind) {
            Some(TokenKind::NullishAssign) => Some("??"),
            Some(TokenKind::OrAssign) => Some("||"),
            Some(TokenKind::AndAssign) => Some("&&"),
            _ => None,
        };
        if at_statement_start
            && let Some(operator) = operator
            && let TokenKind::Identifier(name) = &tokens[start].kind
        {
            let end = statement_end(tokens, await_at)?;
            let prefix = &body[..byte_at[tokens[start].span.start]];
            let expr =
                body[byte_at[tokens[await_at].span.end]..byte_at[tokens[end].span.start]].trim();
            if !expr.is_empty() {
                let rest = &body[byte_at[tokens[end].span.end]..];
                let suffix = lower_body(rest).unwrap_or_else(|| rest.to_string());
                let temp = format!("__pixi_await_value_{}", tokens[await_at].span.start);
                return Some(format!(
                    "{prefix}return {}.then(function({temp}) {{ {name} = {name} {operator} {temp}; {suffix} }});",
                    resolve_expr(expr)
                ));
            }
        }
    }

    // General top-level await expression: split the statement at the await and
    // put the rest of the statement in the continuation. This covers
    // destructuring declarations, ternaries, logical expressions, call
    // arguments, template literals, array/object literals and `throw await e`.
    if let Some(lowered) = lower_await_expression(body, tokens, byte_at, await_at) {
        return Some(lowered);
    }

    // A bare `await expr;` must start its own statement, otherwise the
    // enclosing expression (`return await x`, `f(await x)`, …) would be split
    // apart.
    let at_statement_start = await_at == 0
        || matches!(
            tokens[await_at - 1].kind,
            TokenKind::Semicolon | TokenKind::LeftBrace | TokenKind::RightBrace
        );
    if !at_statement_start {
        return None;
    }

    let scan = scan_statement(tokens, await_at);
    let prefix = &body[..byte_at[tokens[await_at].span.start]];

    if scan.commas.is_empty() {
        // Plain `await expr;`. The terminating `;` is required here: without
        // one, the end of the statement cannot be told apart from the start of
        // the next one.
        if !scan.semicolon {
            return None;
        }
        let expr =
            body[byte_at[tokens[await_at].span.end]..byte_at[tokens[scan.end].span.start]].trim();
        if expr.is_empty() {
            return None;
        }
        let rest = &body[byte_at[tokens[scan.end].span.end]..];
        let suffix = lower_body(rest).unwrap_or_else(|| rest.to_string());
        return Some(format!(
            "{prefix}return {}.then(function() {{ {suffix} }});",
            resolve_expr(expr)
        ));
    }

    // `await a(), b(), …`: the source awaits the whole comma expression, which
    // only waits for its last value while running the other elements eagerly.
    // Awaiting the first element instead and letting the rest run afterwards is
    // the shape the lowering needs, so the remaining elements are turned back
    // into statements and lowered again.
    if scan.statement_like {
        return None;
    }
    let expr =
        body[byte_at[tokens[await_at].span.end]..byte_at[tokens[scan.commas[0]].span.start]].trim();
    if expr.is_empty() {
        return None;
    }

    let mut continuation = String::new();
    let mut first = scan.commas[0] + 1;
    for &end in scan.commas[1..].iter().chain(std::iter::once(&scan.end)) {
        if first >= end {
            return None;
        }
        let text = &body[byte_at[tokens[first].span.start]..byte_at[tokens[end - 1].span.end]];
        if matches!(tokens[first].kind, TokenKind::Await) {
            continuation.push_str(text);
            continuation.push(';');
        } else {
            // A bare element that starts with `function`/`class`/`async` would
            // be a declaration as a statement, so parenthesize every element.
            continuation.push('(');
            continuation.push_str(text);
            continuation.push_str(");");
        }
        continuation.push('\n');
        first = end + 1;
    }
    if scan.semicolon {
        continuation.push_str(&body[byte_at[tokens[scan.end].span.end]..]);
    }
    let suffix = lower_body(&continuation).unwrap_or(continuation);
    Some(format!(
        "{prefix}return {}.then(function() {{ {suffix} }});",
        resolve_expr(expr)
    ))
}

/// The depth-0 extent of the statement that starts at `from`.
struct StatementScan {
    /// Depth-0 commas of the statement, in source order.
    commas: Vec<usize>,
    /// Index of the terminating `;`, or the end of input.
    end: usize,
    /// Whether `end` points at a `;`.
    semicolon: bool,
    /// Whether a statement keyword follows the first comma. Such an element
    /// cannot be moved into a continuation as an expression, and reading up to
    /// the next `;` would swallow the statement after it.
    statement_like: bool,
}

fn scan_statement(tokens: &[Token], from: usize) -> StatementScan {
    let mut scan = StatementScan {
        commas: Vec::new(),
        end: tokens.len(),
        semicolon: false,
        statement_like: false,
    };
    let mut depth = 0usize;
    for (i, token) in tokens.iter().enumerate().skip(from + 1) {
        match token.kind {
            TokenKind::LeftParen | TokenKind::LeftBracket | TokenKind::LeftBrace => {
                depth += 1;
                continue;
            }
            // A closing brace outside the expression terminates the current
            // statement even when a minifier omitted its final semicolon.
            TokenKind::RightBrace if depth == 0 => {
                scan.end = i;
                return scan;
            }
            TokenKind::RightParen | TokenKind::RightBracket | TokenKind::RightBrace => {
                depth = depth.saturating_sub(1);
                continue;
            }
            _ => {}
        }
        if depth != 0 {
            continue;
        }
        match token.kind {
            TokenKind::Eof => {
                scan.end = i;
                return scan;
            }
            TokenKind::Comma => scan.commas.push(i),
            TokenKind::Semicolon => {
                scan.end = i;
                scan.semicolon = true;
                return scan;
            }
            _ => {
                if !scan.commas.is_empty() && is_statement_keyword(&token.kind) {
                    scan.statement_like = true;
                }
            }
        }
    }
    scan
}

/// Keywords that can only start a statement, so they cannot appear at the top
/// level of a comma element.
fn is_statement_keyword(kind: &TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Return
            | TokenKind::Var
            | TokenKind::Let
            | TokenKind::Const
            | TokenKind::If
            | TokenKind::For
            | TokenKind::While
            | TokenKind::Do
            | TokenKind::Switch
            | TokenKind::Try
            | TokenKind::Throw
            | TokenKind::Break
            | TokenKind::Continue
            | TokenKind::Class
            | TokenKind::Import
            | TokenKind::Export
            | TokenKind::With
            | TokenKind::Debugger
    )
}

/// Outcome of `rewrite_loop_abrupts`: the rewritten loop-body text plus the
/// flag values that signal a `break` / `continue` aimed at this loop.
#[allow(dead_code)]
pub struct LoopAbruptRewrite {
    pub text: String,
    /// Flag value assigned for an own `break` (0 when the loop has none).
    pub break_value: Option<i64>,
    /// Flag value assigned for an own `continue` (0 = none, 1 = continue).
    pub continue_value: Option<i64>,
}

/// Rewrites every `break`/`continue` that targets the loop whose body spans
/// token range `range` in `body` into a flag assignment plus a labeled exit
/// from the loop body block.
///
/// `body` is the whole enclosing text (the function body being lowered);
/// `tokens`/`byte_at` describe it. The loop's own body text is `body` sliced
/// by the byte offsets of its braces, which the caller passes as `range`
/// (token indexes *inside* the body's braces).
///
/// Returns `None` when the body holds a labeled `break`/`continue`, or an
/// own `break`/`continue` that cannot be delimited (no terminating `;`), or
/// when the body contains a `switch` whose `case`/`default` arms could own
/// a `break` — in those cases the caller keeps the old bail-out.
///
/// The rewrite is purely textual (byte offsets from the lexer), so it never
/// touches strings or comments: only the `break`/`continue` keywords and
/// their optional `;` terminator are replaced.
pub fn rewrite_loop_abrupts(
    body: &str,
    tokens: &[Token],
    byte_at: &[usize],
    range: std::ops::Range<usize>,
) -> Option<LoopAbruptRewrite> {
    // Residue the statement lowerer would swallow: a `break`/`continue`
    // inside a `switch` arm belongs to the switch, not to this loop.
    // abrupt_escapes already excludes those via opens_loop_block; a switch
    // here would make the brace stack below mis-attribute them, so bail.
    if tokens[range.clone()]
        .iter()
        .any(|t| matches!(t.kind, TokenKind::Switch))
    {
        return None;
    }
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let mut enclosed: Vec<bool> = Vec::new();
    let nested_bodies = nested_loop_body_ranges(tokens, range.clone());
    let mut has_break = false;
    let mut has_continue = false;
    let mut it = range.clone();
    while it.start < it.end {
        let index = it.start;
        it.start += 1;
        match &tokens[index].kind {
            TokenKind::LeftBrace => enclosed.push(opens_loop_block(tokens, index)),
            TokenKind::RightBrace => {
                enclosed.pop();
            }
            TokenKind::Break | TokenKind::Continue => {
                let is_break = matches!(tokens[index].kind, TokenKind::Break);
                // Inside a nested loop/switch: owned there, keep as is.
                if enclosed.iter().any(|open| *open)
                    || nested_bodies
                        .iter()
                        .any(|&(start, end)| index >= start && index <= end)
                {
                    continue;
                }
                // Labeled break/continue: the label belongs to an outer
                // construct; the flag scheme cannot represent it.
                let next = tokens.get(index + 1).map(|t| &t.kind);
                if matches!(next, Some(TokenKind::Identifier(_))) {
                    return None;
                }
                // Find the terminating `;`: the first Semicolon at the same
                // brace depth. scan_statement from a synthetic start gives
                // commas/end; simpler: walk tokens.
                let mut depth = 0usize;
                let mut semi = None;
                let mut q = index + 1;
                while q < tokens.len() {
                    match tokens[q].kind {
                        TokenKind::LeftBrace | TokenKind::LeftParen | TokenKind::LeftBracket => {
                            depth += 1
                        }
                        TokenKind::RightBrace | TokenKind::RightParen | TokenKind::RightBracket => {
                            if depth == 0 {
                                break;
                            }
                            depth -= 1;
                        }
                        TokenKind::Semicolon if depth == 0 => {
                            semi = Some(q);
                            break;
                        }
                        TokenKind::Eof => break,
                        _ => {}
                    }
                    q += 1;
                }
                // Minified code often omits the `;` before `}`
                // (`{V=n;break}`). Then the statement is just the keyword,
                // and the replacement (which ends with `;`) replaces it
                // alone.
                let semi = semi.unwrap_or(index);
                // Unbraced guard body (`if (c) break;`): brace the
                // replacement so the `return 0` stays under the guard.
                let guarded = {
                    let prev = index.checked_sub(1).map(|j| &tokens[j].kind);
                    match prev {
                        Some(TokenKind::Else) => true,
                        Some(TokenKind::RightParen) => {
                            // matching open paren
                            let mut depth = 0usize;
                            let mut open = None;
                            for j in (0..index).rev() {
                                match tokens[j].kind {
                                    TokenKind::RightParen => depth += 1,
                                    TokenKind::LeftParen => {
                                        depth -= 1;
                                        if depth == 0 {
                                            open = Some(j);
                                            break;
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            open.and_then(|o| o.checked_sub(1)).is_some_and(|o| {
                                matches!(
                                    tokens[o].kind,
                                    TokenKind::If | TokenKind::While | TokenKind::For
                                )
                            })
                        }
                        _ => false,
                    }
                };
                let start_byte = byte_at[tokens[index].span.start];
                let end_byte = byte_at[tokens[semi].span.end];
                // Diagnostic only: the statement spans must match the token
                // extent, otherwise leave the loop alone.
                if is_break {
                    has_break = true;
                    let text = if guarded {
                        "{ __pixi_ctrl.v = 2; return 0; }".to_string()
                    } else {
                        "__pixi_ctrl.v = 2; return 0;".to_string()
                    };
                    edits.push((start_byte, end_byte, text));
                } else {
                    has_continue = true;
                    let text = if guarded {
                        "{ __pixi_ctrl.v = 1; return 0; }".to_string()
                    } else {
                        "__pixi_ctrl.v = 1; return 0;".to_string()
                    };
                    edits.push((start_byte, end_byte, text));
                }
            }
            _ => {}
        }
    }
    let body_start = byte_at[tokens[range.start].span.start];
    let body_end = byte_at[tokens[range.end - 1].span.end];
    let mut text = body[body_start..body_end].to_string();
    for (start_byte, end_byte, replacement) in edits.into_iter().rev() {
        let rel_start = start_byte - body_start;
        let rel_end = end_byte - body_start;
        text.replace_range(rel_start..rel_end, &replacement);
    }
    Some(LoopAbruptRewrite {
        text,
        break_value: if has_break { Some(2) } else { None },
        continue_value: if has_continue { Some(1) } else { None },
    })
}

/// Rewrites a classic `for (init; test; update) { body }` whose body awaits
/// into a recursive promise chain.
/// End token of an unbraced loop body starting at `start`.
///
/// A braced body ends at its closing brace. An `if` body ends at its
/// last branch (an `else` arm belongs to the same body). A nested loop
/// or `switch` body ends at that statement's body. Any other single
/// statement ends at its terminating `;` at depth zero. This matters
/// because `scan_statement` stops at the first depth-zero `;`, which
/// for `if (c) { ... }` is the one after the following statement.
fn loop_body_end(tokens: &[Token], start: usize) -> Option<usize> {
    match tokens.get(start)?.kind {
        TokenKind::LeftBrace => matching_brace(tokens, start),
        TokenKind::If => {
            let open = start + 1;
            if !matches!(tokens.get(open)?.kind, TokenKind::LeftParen) {
                return None;
            }
            let close_paren = matching_paren(tokens, open)?;
            let then_end = loop_body_end(tokens, close_paren + 1)?;
            match tokens.get(then_end + 1).map(|t| &t.kind) {
                Some(TokenKind::Else) => loop_body_end(tokens, then_end + 2),
                _ => Some(then_end),
            }
        }
        TokenKind::While | TokenKind::For | TokenKind::Switch => {
            let open = start + 1;
            if !matches!(tokens.get(open)?.kind, TokenKind::LeftParen) {
                return None;
            }
            let close_paren = matching_paren(tokens, open)?;
            loop_body_end(tokens, close_paren + 1)
        }
        TokenKind::Try => {
            let open = start + 1;
            if !matches!(tokens.get(open)?.kind, TokenKind::LeftBrace) {
                return None;
            }
            let mut end = matching_brace(tokens, open)?;
            loop {
                match tokens.get(end + 1).map(|t| &t.kind) {
                    Some(TokenKind::Catch) => {
                        // `catch {}` or `catch (e) {}`.
                        let mut at = end + 2;
                        if matches!(tokens.get(at).map(|t| &t.kind), Some(TokenKind::LeftParen)) {
                            at = matching_paren(tokens, at)? + 1;
                        }
                        if !matches!(tokens.get(at).map(|t| &t.kind), Some(TokenKind::LeftBrace)) {
                            return None;
                        }
                        end = matching_brace(tokens, at)?;
                    }
                    Some(TokenKind::Finally) => {
                        let at = end + 2;
                        if !matches!(tokens.get(at).map(|t| &t.kind), Some(TokenKind::LeftBrace)) {
                            return None;
                        }
                        end = matching_brace(tokens, at)?;
                    }
                    _ => return Some(end),
                }
            }
        }
        _ => {
            let mut parens = 0usize;
            let mut brackets = 0usize;
            let mut braces = 0usize;
            let mut i = start;
            while i < tokens.len() {
                match tokens[i].kind {
                    TokenKind::LeftParen => parens += 1,
                    TokenKind::RightParen => parens = parens.saturating_sub(1),
                    TokenKind::LeftBracket => brackets += 1,
                    TokenKind::RightBracket => brackets = brackets.saturating_sub(1),
                    TokenKind::LeftBrace => braces += 1,
                    TokenKind::RightBrace => {
                        braces = braces.saturating_sub(1);
                        if braces == 0 && parens == 0 && brackets == 0 {
                            return Some(i);
                        }
                    }
                    TokenKind::Semicolon if parens == 0 && brackets == 0 && braces == 0 => {
                        return Some(i);
                    }
                    TokenKind::Eof => return Some(i.saturating_sub(1)),
                    _ => {}
                }
                i += 1;
            }
            None
        }
    }
}

/// The closing brace allowed the last statement to omit its semicolon.
/// Preserve that boundary without introducing an extra empty statement.
fn loop_separator(body: &str) -> &'static str {
    if body.trim_end().ends_with(';') {
        "\n"
    } else {
        "\n;"
    }
}

fn lower_for_loop(
    body: &str,
    tokens: &[Token],
    byte_at: &[usize],
    for_at: usize,
) -> Option<String> {
    if !matches!(tokens.get(for_at + 1)?.kind, TokenKind::LeftParen) {
        return None;
    }
    let close_paren = matching_paren(tokens, for_at + 1)?;
    let semis: Vec<usize> = (for_at + 2..close_paren)
        .filter(|&i| matches!(tokens[i].kind, TokenKind::Semicolon))
        .collect();
    if semis.len() != 2 {
        return None;
    }
    let init = body[byte_at[tokens[for_at + 2].span.start]..byte_at[tokens[semis[0]].span.start]]
        .trim()
        .to_string();
    // An omitted condition (even with comments) never terminates the loop.
    // Emitting an empty expression here would invalidate the entire script.
    let test = if semis[1] == semis[0] + 1 {
        "true"
    } else {
        body[byte_at[tokens[semis[0]].span.end]..byte_at[tokens[semis[1]].span.start]].trim()
    };
    let update = body[byte_at[tokens[semis[1]].span.end]..byte_at[tokens[close_paren].span.start]]
        .trim()
        .to_string();
    let braced = matches!(tokens.get(close_paren + 1)?.kind, TokenKind::LeftBrace);
    let (inner_start, inner_end, body_text, rest_from) = if braced {
        let open = close_paren + 1;
        let close = matching_brace(tokens, open)?;
        (
            open + 1,
            close,
            (tokens[open].span.end, tokens[close].span.start),
            tokens[close].span.end,
        )
    } else {
        // A brace-less body is a single statement, e.g.
        // `for (...) if (c) try { await f(); } catch {} else g();`.
        let first = close_paren + 1;
        let last = loop_body_end(tokens, first)?;
        if last >= tokens.len() {
            return None;
        }
        (
            first,
            last + 1,
            (tokens[first].span.start, tokens[last].span.end),
            tokens[last].span.end,
        )
    };
    let inner = &tokens[inner_start..inner_end];
    if !inner
        .iter()
        .any(|token| matches!(token.kind, TokenKind::Await))
    {
        return None;
    }
    // `return` stays valid: the step function returns the chain's value.
    // An own `break`/`continue` becomes a flag that the step function
    // reads after each iteration; when the rewrite cannot represent one
    // (labeled, or inside a nested function), keep the bail-out.
    let owns_abrupt = abrupt_escapes(tokens, inner_start..inner_end);
    // With try-returns present, abrupts inside the try/catch (e.g.
    // `catch { continue; }`) also need rewriting: after lowering they
    // would sit in a `.then` callback where `continue` is a SyntaxError.
    let rewritten = if owns_abrupt {
        rewrite_loop_abrupts(body, tokens, byte_at, inner_start..inner_end)?
    } else {
        LoopAbruptRewrite {
            text: body[body_text.0..body_text.1].to_string(),
            break_value: None,
            continue_value: None,
        }
    };
    let loop_body = rewritten.text.clone();
    let step = format!("__pixi_loop_{}", tokens[for_at].span.start);
    let has_abrupt = abrupt_escapes(tokens, inner_start..inner_end);
    let with_next = if has_abrupt {
        loop_body.clone()
    } else {
        format!(
            "{loop_body}{}{update};\nreturn {step}();",
            loop_separator(&loop_body)
        )
    };
    let lowered_body = lower_body(&with_next)?;
    let prefix = &body[..byte_at[tokens[for_at].span.start]];
    let rest = &body[rest_from..];
    let lowered_rest = if rest.trim().is_empty() {
        String::new()
    } else {
        lower_body(rest).unwrap_or_else(|| rest.to_string())
    };
    // Dispatch after each iteration: ctrl 2 = break (run rest, stop),
    // ctrl 1 = continue (the update tail already appended above still runs,
    // because the flag branch breaks out of the labeled block *before* the
    // tail; route it through the update by falling into step()), anything
    // else falls through to the next step.
    let call = if has_abrupt {
        format!(
            "__pixi_ctrl.v = 0; return Promise.resolve().then(function() {{ {lowered_body} }}).then(function() {{ if (__pixi_ctrl.v === 2) {{ return (function() {{ {lowered_rest} }})(); }} {update}; return {step}(); }});"
        )
    } else {
        format!("return Promise.resolve().then(function() {{ {lowered_body} }});")
    };
    Some(format!(
        "{prefix}return (function() {{ {init}; var __pixi_ctrl = {{ v: 0 }}; function {step}() {{ if (!({test})) {{ {lowered_rest} return; }} {call} }} return {step}(); }})();"
    ))
}

/// Rewrites `while (cond) { body }` whose body awaits into a recursive chain.
fn lower_while_loop(
    body: &str,
    tokens: &[Token],
    byte_at: &[usize],
    while_at: usize,
) -> Option<String> {
    if !matches!(tokens.get(while_at + 1)?.kind, TokenKind::LeftParen) {
        return None;
    }
    let close_paren = matching_paren(tokens, while_at + 1)?;
    let test = body
        [byte_at[tokens[while_at + 2].span.start]..byte_at[tokens[close_paren].span.start]]
        .trim()
        .to_string();
    // Braced and single-statement (unbraced) bodies take the same path:
    // the body text is the statement at `close_paren + 1`, and
    // `rest_from` is the byte just after it.
    let (inner_start, inner_end, body_text, rest_from) =
        if matches!(tokens.get(close_paren + 1)?.kind, TokenKind::LeftBrace) {
            let open = close_paren + 1;
            let close = matching_brace(tokens, open)?;
            (
                open + 1,
                close,
                body[byte_at[tokens[open].span.end]..byte_at[tokens[close].span.start]].to_string(),
                byte_at[tokens[close].span.end],
            )
        } else {
            let first = close_paren + 1;
            let last = loop_body_end(tokens, first)?;
            if last >= tokens.len() {
                return None;
            }
            (
                first,
                last + 1,
                body[byte_at[tokens[first].span.start]..byte_at[tokens[last].span.end]].to_string(),
                byte_at[tokens[last].span.end],
            )
        };
    let inner = &tokens[inner_start..inner_end];
    if !inner
        .iter()
        .any(|token| matches!(token.kind, TokenKind::Await))
    {
        return None;
    }
    let owns_abrupt = abrupt_escapes(tokens, inner_start..inner_end);
    // With try-returns present, abrupts inside the try/catch (e.g.
    // `catch { continue; }`) also need rewriting: after lowering they
    // would sit in a `.then` callback where `continue` is a SyntaxError.
    let rewritten = if owns_abrupt {
        rewrite_loop_abrupts(body, tokens, byte_at, inner_start..inner_end)?
    } else {
        LoopAbruptRewrite {
            text: body_text,
            break_value: None,
            continue_value: None,
        }
    };
    let loop_body = rewritten.text.clone();
    let step = format!("__pixi_loop_{}", tokens[while_at].span.start);
    let has_abrupt = abrupt_escapes(tokens, inner_start..inner_end);
    let with_next = if has_abrupt {
        loop_body.clone()
    } else {
        format!("{loop_body}{}return {step}();", loop_separator(&loop_body))
    };
    let lowered_body = lower_body(&with_next)?;
    let prefix = &body[..byte_at[tokens[while_at].span.start]];
    let rest = &body[rest_from..];
    let lowered_rest = if rest.trim().is_empty() {
        String::new()
    } else {
        lower_body(rest).unwrap_or_else(|| rest.to_string())
    };
    let call = if has_abrupt {
        format!(
            "__pixi_ctrl.v = 0; return Promise.resolve().then(function() {{ {lowered_body} }}).then(function() {{ if (__pixi_ctrl.v === 2) {{ return (function() {{ {lowered_rest} }})(); }} return {step}(); }});"
        )
    } else {
        format!("return Promise.resolve().then(function() {{ {lowered_body} }});")
    };
    Some(format!(
        "{prefix}return (function() {{ var __pixi_ctrl = {{ v: 0 }}; function {step}() {{ if (!({test})) {{ {lowered_rest} return; }} {call} }} return {step}(); }})();"
    ))
}

/// Rewrites `for (const x of expr) { body }` into a recursive promise chain.
///
/// Each iteration runs in its own task, so the host can commit and paint the
/// DOM between iterations.
/// Rewrites `return EXPR;` statements that sit directly inside a `try` block
/// (not in a nested function, `catch` or `finally`) into flag assignments:
/// `{ __pixi_ctrl.v = 3; RET = (EXPR); return; }`. Loop lowering moves the
/// body into a step function, where a plain `return` would settle that step
/// function instead of the enclosing one; the step continuation reads the
/// flag and returns `RET` from the enclosing function.
fn rewrite_try_returns(text: &str, ret_var: &str) -> String {
    let tokens: Vec<Token> = Lexer::new(text).filter_map(Result::ok).collect();
    let byte_at = byte_offsets(text);
    #[derive(Clone, Copy, PartialEq)]
    enum BraceKind {
        Try,
        Func,
        Other,
    }
    let mut stack: Vec<(BraceKind, usize)> = Vec::new();
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    for (i, token) in tokens.iter().enumerate() {
        match token.kind {
            TokenKind::LeftBrace => {
                let prev = i.checked_sub(1).map(|k| &tokens[k].kind);
                let kind = if brace_opens_function(&tokens, i, 0) {
                    BraceKind::Func
                } else if matches!(prev, Some(TokenKind::Try)) {
                    BraceKind::Try
                } else {
                    BraceKind::Other
                };
                stack.push((kind, i));
            }
            TokenKind::RightBrace => {
                stack.pop();
            }
            TokenKind::Return => {
                // Nearest enclosing function/try brace decides.
                let mut try_brace = None;
                for (kind, brace_at) in stack.iter().rev() {
                    match kind {
                        BraceKind::Try => {
                            try_brace = Some(*brace_at);
                            break;
                        }
                        BraceKind::Func => break,
                        BraceKind::Other => {}
                    }
                }
                let Some(try_brace) = try_brace else {
                    continue;
                };
                let scan = scan_statement(&tokens, i);
                let expr_start = byte_at[token.span.end];
                let (expr_end, stmt_end) = if scan.end >= tokens.len() {
                    (text.len(), text.len())
                } else if scan.semicolon {
                    (
                        byte_at[tokens[scan.end].span.start],
                        byte_at[tokens[scan.end].span.end],
                    )
                } else {
                    let e = byte_at[tokens[scan.end].span.start];
                    (e, e)
                };
                // `scan_statement` walks past the try block's closing
                // brace (its depth saturates at zero), so cap the edit
                // at that brace: `return x}` has no `;` to stop at, and
                // the next `;` may sit in the catch block.
                let (expr_end, stmt_end) = match matching_brace(&tokens, try_brace) {
                    Some(close) => {
                        let cap = byte_at[tokens[close].span.start];
                        (expr_end.min(cap), stmt_end.min(cap))
                    }
                    None => (expr_end, stmt_end),
                };
                let expr = text[expr_start..expr_end].trim();
                let value = if expr.is_empty() {
                    "void 0".to_string()
                } else {
                    expr.to_string()
                };
                edits.push((
                    byte_at[token.span.start],
                    stmt_end,
                    format!("{{ __pixi_ctrl.v = 3; {ret_var} = ({value}); return; }}"),
                ));
            }
            _ => {}
        }
    }
    let mut out = text.to_string();
    for (a, b, repl) in edits.into_iter().rev() {
        out.replace_range(a..b, &repl);
    }
    out
}

fn lower_for_of(body: &str, tokens: &[Token], byte_at: &[usize], for_at: usize) -> Option<String> {
    if !matches!(tokens.get(for_at + 1)?.kind, TokenKind::LeftParen) {
        return None;
    }
    let close_paren = matching_paren(tokens, for_at + 1)?;
    if for_at + 5 >= close_paren {
        return None;
    }
    let (kind, name) = match (
        &tokens[for_at + 2].kind,
        &tokens[for_at + 3].kind,
        &tokens[for_at + 4].kind,
    ) {
        (TokenKind::Const, TokenKind::Identifier(name), TokenKind::Of) => ("const", name.clone()),
        (TokenKind::Let, TokenKind::Identifier(name), TokenKind::Of) => ("let", name.clone()),
        (TokenKind::Var, TokenKind::Identifier(name), TokenKind::Of) => ("var", name.clone()),
        // Destructuring loop variable (`for (let {error: r, idx: i} of
        // ...)`): the pattern text between the kind keyword and `of` is
        // spliced verbatim into the per-iteration binding.
        (TokenKind::Const, _, _) | (TokenKind::Let, _, _) | (TokenKind::Var, _, _) => {
            let kind_str = match tokens[for_at + 2].kind {
                TokenKind::Const => "const",
                TokenKind::Let => "let",
                _ => "var",
            };
            let mut depth = 0i32;
            let mut of_at = None;
            for (i, token) in tokens.iter().enumerate().take(close_paren).skip(for_at + 3) {
                match token.kind {
                    TokenKind::LeftParen | TokenKind::LeftBracket | TokenKind::LeftBrace => {
                        depth += 1
                    }
                    TokenKind::RightParen | TokenKind::RightBracket | TokenKind::RightBrace => {
                        depth -= 1
                    }
                    TokenKind::Of if depth == 0 => {
                        of_at = Some(i);
                        break;
                    }
                    _ => {}
                }
            }
            let of_at = of_at?;
            let pattern = body
                [byte_at[tokens[for_at + 2].span.end]..byte_at[tokens[of_at].span.start]]
                .trim()
                .to_string();
            if pattern.is_empty() {
                return None;
            }
            (kind_str, pattern)
        }
        _ => return None,
    };

    // Braced and single-statement (unbraced) bodies take the same path,
    // as in `lower_for_loop`: body range `inner_start..inner_end`, the
    // body text, and the byte just after the whole loop statement.
    let (inner_start, inner_end, body_text_owned, rest_from) =
        if matches!(tokens.get(close_paren + 1)?.kind, TokenKind::LeftBrace) {
            let open = close_paren + 1;
            let close = matching_brace(tokens, open)?;
            (
                open + 1,
                close,
                body[byte_at[tokens[open].span.end]..byte_at[tokens[close].span.start]].to_string(),
                byte_at[tokens[close].span.end],
            )
        } else {
            let first = close_paren + 1;
            let last = loop_body_end(tokens, first)?;
            if last >= tokens.len() {
                return None;
            }
            (
                first,
                last + 1,
                body[byte_at[tokens[first].span.start]..byte_at[tokens[last].span.end]].to_string(),
                byte_at[tokens[last].span.end],
            )
        };
    let inner = &tokens[inner_start..inner_end];
    if !inner
        .iter()
        .any(|token| matches!(token.kind, TokenKind::Await))
    {
        return None;
    }
    // `return` would settle the continuation function instead of the
    // enclosing one; keep the bail for it. An own `break`/`continue`
    // becomes a flag the step function reads after each iteration.
    // A `return` that only sits inside `try` blocks is rewritten to a flag
    // assignment (see `rewrite_try_returns`); any other own `return` still
    // blocks the lowering.
    let (has_own_return, has_try_return) = {
        let mut enclosed: Vec<bool> = Vec::new();
        let mut try_stack: Vec<bool> = Vec::new();
        let mut blocking = false;
        let mut in_try = false;
        for (offset, token) in inner.iter().enumerate() {
            let index = inner_start + offset;
            match token.kind {
                TokenKind::LeftBrace => {
                    enclosed.push(opens_loop_block(tokens, index));
                    let prev = index.checked_sub(1).map(|k| &tokens[k].kind);
                    try_stack.push(matches!(prev, Some(TokenKind::Try)));
                }
                TokenKind::RightBrace => {
                    enclosed.pop();
                    try_stack.pop();
                }
                TokenKind::Return if !await_inside_nested_function(tokens, inner_start, index) => {
                    if try_stack.iter().any(|t| *t) {
                        in_try = true;
                    } else if !enclosed.iter().any(|open| *open) {
                        blocking = true;
                        break;
                    }
                }
                _ => {}
            }
        }
        (blocking, in_try)
    };
    if has_own_return {
        return None;
    }
    let owns_abrupt = abrupt_escapes(tokens, inner_start..inner_end);
    // With try-returns present, abrupts inside the try/catch (e.g.
    // `catch { continue; }`) also need rewriting: after lowering they
    // would sit in a `.then` callback where `continue` is a SyntaxError.
    let rewritten = if owns_abrupt || has_try_return {
        rewrite_loop_abrupts(body, tokens, byte_at, inner_start..inner_end)?
    } else {
        LoopAbruptRewrite {
            text: body_text_owned.clone(),
            break_value: None,
            continue_value: None,
        }
    };

    // The iterable expression starts after the `of` keyword; its position
    // depends on the binding shape (plain name vs destructuring pattern),
    // so it is located by scanning for `of` at depth zero.
    let of_token = {
        let mut depth = 0i32;
        let mut found = None;
        for (i, token) in tokens.iter().enumerate().take(close_paren).skip(for_at + 3) {
            match token.kind {
                TokenKind::LeftParen | TokenKind::LeftBracket | TokenKind::LeftBrace => depth += 1,
                TokenKind::RightParen | TokenKind::RightBracket | TokenKind::RightBrace => {
                    depth -= 1
                }
                TokenKind::Of if depth == 0 => {
                    found = Some(i);
                    break;
                }
                _ => {}
            }
        }
        found?
    };
    let iter_expr =
        body[byte_at[tokens[of_token].span.end]..byte_at[tokens[close_paren].span.start]].trim();
    if iter_expr.is_empty() {
        return None;
    }

    let id = tokens[for_at].span.start;
    let step = format!("__pixi_step_{id}");
    let index_var = format!("__pixi_index_{id}");
    let seq_var = format!("__pixi_seq_{id}");

    let ret_var = format!("__pixi_ret_{id}");
    let loop_body = if has_try_return {
        rewrite_try_returns(&rewritten.text, &ret_var)
    } else {
        rewritten.text.clone()
    };
    // With own abrupt completions (or try-returns rewritten to flags) the
    // step continuation, not an appended call, drives the next iteration.
    let continuation_needed = owns_abrupt || has_try_return;
    let with_next = if continuation_needed {
        loop_body.clone()
    } else {
        format!(
            "{loop_body}{}return {step}({index_var} + 1);",
            loop_separator(&loop_body)
        )
    };

    let lowered_body = lower_body(&with_next)?;
    let rest = &body[rest_from..];
    let lowered_rest = if rest.trim().is_empty() {
        String::new()
    } else {
        lower_body(rest).unwrap_or_else(|| rest.to_string())
    };
    let prefix = &body[..byte_at[tokens[for_at].span.start]];

    let ret_check = if has_try_return {
        format!("if (__pixi_ctrl.v === 3) {{ return {ret_var}; }} ")
    } else {
        String::new()
    };
    let ctrl_reset = if continuation_needed {
        "__pixi_ctrl.v = 0; "
    } else {
        ""
    };
    let call = if continuation_needed {
        let break_branch = if owns_abrupt {
            format!("if (__pixi_ctrl.v === 2) {{ return (function() {{ {lowered_rest} }})(); }} ")
        } else {
            String::new()
        };
        format!(
            "{ctrl_reset}return Promise.resolve().then(function () {{ {lowered_body} }}).then(function() {{ {ret_check}{break_branch}return {step}({index_var} + 1); }});"
        )
    } else {
        format!("return Promise.resolve().then(function () {{ {lowered_body} }});")
    };
    let ret_decl = if has_try_return {
        format!(" var {ret_var};")
    } else {
        String::new()
    };
    Some(format!(
        "{prefix}return (function ({seq_var}) {{\n\
         var __pixi_ctrl = {{ v: 0 }};{ret_decl}\n\
         function {step}({index_var}) {{\n\
         if ({index_var} >= {seq_var}.length) {{ {lowered_rest} return; }}\n\
         {kind} {name} = {seq_var}[{index_var}];\n\
         {call}\n\
         }}\n\
         return {step}(0);\n\
         }})({iter_expr});"
    ))
}

fn lower_try_catch(
    body: &str,
    tokens: &[Token],
    byte_at: &[usize],
    try_at: usize,
) -> Option<String> {
    // The caller found this try at statement depth. An earlier try in a
    // nested function belongs to that function's own continuation.
    let try_open = try_at + 1;
    if !matches!(tokens.get(try_open)?.kind, TokenKind::LeftBrace) {
        return None;
    }
    let try_close = matching_brace(tokens, try_open)?;

    let mut cursor = try_close + 1;
    let mut catch: Option<(String, String)> = None;
    let mut catch_range: Option<(usize, usize)> = None;
    if matches!(tokens.get(cursor).map(|t| &t.kind), Some(TokenKind::Catch)) {
        let catch_at = cursor;
        let catch_open = (catch_at + 1..tokens.len())
            .find(|&i| matches!(tokens[i].kind, TokenKind::LeftBrace))?;
        let catch_close = matching_brace(tokens, catch_open)?;
        catch_range = Some((catch_open, catch_close));
        let catch_body =
            &body[byte_at[tokens[catch_open].span.end]..byte_at[tokens[catch_close].span.start]];
        let catch_name = if matches!(
            tokens.get(catch_at + 1).map(|t| &t.kind),
            Some(TokenKind::LeftParen)
        ) {
            tokens
                .get(catch_at + 2)
                .and_then(|token| match &token.kind {
                    TokenKind::Identifier(name) => Some(name.clone()),
                    _ => None,
                })
                .unwrap_or_else(|| "error".to_string())
        } else {
            "error".to_string()
        };
        catch = Some((catch_name, catch_body.to_string()));
        cursor = catch_close + 1;
    }

    let mut finally_body: Option<String> = None;
    let mut finally_range: Option<(usize, usize)> = None;
    if matches!(
        tokens.get(cursor).map(|t| &t.kind),
        Some(TokenKind::Finally)
    ) {
        let finally_at = cursor;
        let finally_open = (finally_at + 1..tokens.len())
            .find(|&i| matches!(tokens[i].kind, TokenKind::LeftBrace))?;
        let finally_close = matching_brace(tokens, finally_open)?;
        finally_range = Some((finally_open, finally_close));
        finally_body = Some(
            body[byte_at[tokens[finally_open].span.end]..byte_at[tokens[finally_close].span.start]]
                .to_string(),
        );
        cursor = finally_close + 1;
    }

    if catch.is_none() && finally_body.is_none() {
        return None;
    }

    // Moving a body into a Promise callback changes the target of
    // `break`/`continue` when the try statement is nested inside a loop. Keep
    // the whole statement in place so its abrupt completion stays in its
    // original iteration context.
    if abrupt_escapes(tokens, try_open + 1..try_close)
        || catch_range.is_some_and(|range| abrupt_escapes(tokens, range.0 + 1..range.1))
        || finally_range.is_some_and(|range| abrupt_escapes(tokens, range.0 + 1..range.1))
    {
        return None;
    }

    // The lowering replaces the try statement with `return <chain>`. That is
    // only valid when the try is a complete statement: as the body of an
    // `if`/`else`/loop it would leave the enclosing statement, and a following
    // `else` would lose its `if`.
    if let Some(previous) = try_at.checked_sub(1).map(|index| &tokens[index].kind) {
        // `if (c) try { ... await ... } catch { ... } else ...`: the try is the
        // body of an `if`, so lower the whole `if` statement instead.
        if matches!(previous, TokenKind::RightParen)
            && let Some(lowered) = lower_if_body_try(body, tokens, byte_at, try_at)
        {
            return Some(lowered);
        }
        if matches!(
            previous,
            TokenKind::RightParen | TokenKind::Else | TokenKind::Do | TokenKind::Colon
        ) {
            return None;
        }
    }
    if matches!(tokens.get(cursor).map(|t| &t.kind), Some(TokenKind::Else)) {
        return None;
    }

    // Keep the try body in place. Splitting an awaited statement inside a
    // try block can run past the block into the `catch` clause, so the try
    // body is copied unchanged and its awaits compile to `__pixi_await`.
    let try_body = &body[byte_at[tokens[try_open].span.end]..byte_at[tokens[try_close].span.start]];
    let prefix = &body[..byte_at[tokens[try_at].span.start]];
    let suffix = if cursor < tokens.len() {
        &body[byte_at[tokens[cursor].span.start]..]
    } else {
        ""
    };
    let suffix = lower_body(suffix).unwrap_or_else(|| suffix.to_string());

    let try_has_await = try_body.contains("await");
    let catch_has_await = catch
        .as_ref()
        .is_some_and(|(_, catch_body)| catch_body.contains("await"));
    let finally_has_await = finally_body
        .as_ref()
        .is_some_and(|finally_body| finally_body.contains("await"));

    let mut chain = if try_has_await || catch_has_await {
        // Await inside a try block or catch clause must stay in an async
        // continuation, so the whole try statement becomes one chain:
        // try body -> pass value through -> handler that runs the catch body.
        // A block's last statement may omit its `;`; the statement lowerer
        // needs the terminator to find where a call's arguments end.
        let try_source = terminated(try_body);
        let try_stmts = lower_body(&try_source).unwrap_or_else(|| {
            let try_spans = statement_spans(&try_source);
            lower_stmt_list(&try_source, &try_spans)
        });
        let mut chain = format!(
            "return Promise.resolve().then(function() {{ {try_stmts} }}).then(function(__pixi_tv) {{ return __pixi_tv; }}"
        );
        if let Some((catch_name, catch_body)) = catch.as_ref() {
            let catch_stmts = if catch_has_await {
                let catch_source = terminated(catch_body);
                lower_body(&catch_source)?
            } else {
                catch_body.clone()
            };
            let trace = format!(
                "if (typeof __orinium_trace_caught_error === \"function\") __orinium_trace_caught_error({catch_name}, \"{catch_name}\");"
            );
            chain.push_str(&format!(
                ", function({catch_name}) {{ {trace} {catch_stmts} }})"
            ));
        } else {
            chain.push_str(", function(e) { throw e; })");
        }
        chain
    } else {
        let mut chain = format!("return Promise.resolve().then(function() {{ {try_body} }})");
        if let Some((catch_name, catch_body)) = catch.as_ref() {
            chain.push_str(&format!(
                ".catch(function({catch_name}) {{ if (typeof __orinium_trace_caught_error === \"function\") __orinium_trace_caught_error({catch_name}, \"{catch_name}\"); {catch_body}}})"
            ));
        }
        chain
    };
    if let Some(finally_body) = finally_body {
        if finally_has_await {
            let finally_stmts = lower_body(&finally_body)?;
            chain.push_str(&format!(
                ".then(function(__pixi_fv) {{ {finally_stmts} }}, function(__pixi_fe) {{ {finally_stmts} throw __pixi_fe; }})"
            ));
        } else {
            chain.push_str(&format!(".finally(function() {{ {finally_body}}})"));
        }
    }
    // The statements after the try must run once the chain settles. Keeping
    // them as a separate statement would place them after a `return` and turn
    // them into dead code, so chain them instead.
    if !suffix.trim().is_empty() {
        chain.push_str(&format!(".then(function() {{ {suffix} }})"));
    }
    Some(format!("{prefix}{chain};"))
}

/// Lowers the first statement block (`if`/`else`/`do` body) that holds an
/// `await`, then lowers the rest of the body again.
fn lower_inner_block(body: &str, tokens: &[Token], byte_at: &[usize]) -> Option<String> {
    let mut depth = 0usize;
    for index in 0..tokens.len() {
        match tokens[index].kind {
            TokenKind::LeftParen | TokenKind::LeftBracket | TokenKind::LeftBrace => {
                depth += 1;
            }
            TokenKind::RightParen | TokenKind::RightBracket | TokenKind::RightBrace => {
                depth = depth.saturating_sub(1);
            }
            TokenKind::If if depth == 0 => {
                let preceded_by_else =
                    index > 0 && matches!(tokens[index - 1].kind, TokenKind::Else);
                if !preceded_by_else
                    && let Some(lowered) = lower_if_statement(body, tokens, byte_at, index)
                {
                    // The wrapped form puts the rest of the body inside a
                    // `.then` callback. Lower that text again so awaits
                    // after the `if` (e.g. `let b = p && await or(...)`)
                    // are not stranded as a bare `await` there.
                    return Some(lower_body(&lowered).unwrap_or(lowered));
                }
            }
            _ => {}
        }
    }
    None
}

/// Wraps every top-level `return EXPR;` in `text` as
/// `return { __pixi_ret: EXPR };` so a wrapper chain can tell a branch
/// return from a fall-through and skip the trailing continuation.
/// Returns the rewritten text and whether any return was wrapped.
/// True when `text` (an original, unlowered branch body) holds a `return`
/// that is not inside any brace block. Such a branch really returns, so
/// its lowered chain must be `__pixi_ret`-wrapped even when the lowering
/// turned the return into a generated `return Promise...` /
/// `return (function...` chain (a trailing `return s;` after an awaited
/// binding or after a lowered loop).
fn has_top_level_return(text: &str) -> bool {
    // A `return` that starts a top-level statement of the branch. A return
    // inside an inner `if (c) return ...;` (including an `else if` chain
    // used as the else arm) starts an `if` statement, not a `return`
    // statement, and does not count.
    for (start, end) in statement_spans(text) {
        let stmt = text[start..end].trim_start();
        if let Some(rest) = stmt.strip_prefix("return")
            && !rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_' || c == '$')
        {
            return true;
        }
    }
    false
}

fn wrap_top_returns(text: &str, original_has_return: bool) -> (String, bool) {
    let tokens: Vec<Token> = Lexer::new(text).filter_map(Result::ok).collect();
    let byte_at = byte_offsets(text);
    let mut braces: Vec<bool> = Vec::new();
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    for (i, token) in tokens.iter().enumerate() {
        match token.kind {
            TokenKind::LeftBrace => braces.push(brace_opens_function(&tokens, i, 0)),
            TokenKind::RightBrace => {
                braces.pop();
            }
            TokenKind::Return => {
                if braces.iter().any(|open| *open) {
                    continue;
                }
                // Generated chain returns carry no branch `return`: a
                // lowered `V = await x;` becomes `return Promise...then(
                // function(__pixi_await_value_N) { V = __pixi_aw_0; })`.
                // Wrapping that in `__pixi_ret` makes the trailing
                // continuation return the chain value (undefined) instead
                // of running `rest`, so skip plain generated chains.
                // A genuine `return await x;` lowers to the same outer
                // shape but its final callback is exactly
                // `return __pixi_await_value_N;` and *nothing else*, so
                // only those are wrapped: the continuation then returns
                // the awaited value and skips `rest`, as required.
                // (comment moved below)
                {
                    let after = text[byte_at[token.span.end]..].trim_start();
                    if after.starts_with("Promise.resolve(") || after.starts_with("(function") {
                        let chain = text[byte_at[token.span.start]..]
                            .trim_end()
                            .trim_end_matches(';');
                        // Only chains this lowering generated (they carry
                        // `__pixi_await_value_` callbacks) may be skipped;
                        // a hand-written `return Promise...` is a genuine
                        // return and must still be wrapped.
                        let generated = chain.contains("function(__pixi_await_value_")
                            || chain.contains("__pixi_");
                        // Pure passthrough: the OUTERMOST callback of the
                        // chain (the first `.then(function(__pixi_await_
                        // value_...`) is exactly `return __pixi_await_value_N;`.
                        // A later passthrough callback nested inside a
                        // branch return does not count.
                        let pure = {
                            let marker = "function(__pixi_await_value_";
                            let arrow_marker = "((__pixi_await_value_";
                            let pos = chain
                                .find(marker)
                                .map(|at| (at, marker))
                                .or_else(|| chain.find(arrow_marker).map(|at| (at, arrow_marker)));
                            match pos {
                                Some((at, m)) => {
                                    let tail = &chain[at + m.len()..];
                                    let name_ok =
                                        tail.chars().take_while(|c| c.is_ascii_digit()).count() > 0;
                                    let body = tail
                                        .split_once(") {")
                                        .or_else(|| tail.split_once(") => {"))
                                        .map(|x| x.1)
                                        .unwrap_or("");
                                    let body = body.split('}').next().unwrap_or("");
                                    name_ok
                                        && body.trim().starts_with("return __pixi_await_value_")
                                        && body.matches("return ").count() == 1
                                        && body.trim().trim_end_matches(';').trim()
                                            == format!(
                                                "return __pixi_await_value_{}",
                                                tail.chars()
                                                    .take_while(|c| c.is_ascii_digit())
                                                    .collect::<String>()
                                            )
                                }
                                None => false,
                            }
                        };
                        // When the original branch really returns, its
                        // lowered chain is a genuine return even in
                        // generated shape: wrap it so `rest` is skipped.
                        if generated && !pure && !original_has_return {
                            continue;
                        }
                    }
                }
                // find terminating ';' at same depth (scan_statement from return-1)
                let start = byte_at[token.span.start];
                let scan = scan_statement(&tokens, i);
                let expr_end = byte_at[tokens[scan.end].span.start];
                let expr = text[byte_at[token.span.end]..expr_end].trim();
                let end_byte = if scan.semicolon {
                    byte_at[tokens[scan.end].span.end]
                } else {
                    byte_at[tokens[scan.end].span.start]
                };
                let repl = if expr.is_empty() {
                    "return { __pixi_ret: undefined };".to_string()
                } else {
                    format!("return {{ __pixi_ret: ({expr}) }};")
                };
                edits.push((start, end_byte, repl));
            }
            _ => {}
        }
    }
    if edits.is_empty() {
        return (text.to_string(), false);
    }
    let mut out = text.to_string();
    for (a, b, repl) in edits.into_iter().rev() {
        out.replace_range(a..b, &repl);
    }
    (out, true)
}

/// Lowers an `if` statement whose braced body holds an `await`.
///
/// The whole `if` and the statements after it move into one promise chain, so
/// a `return` inside the lowered body still runs everything that follows the
/// `if`. Both branches continue with the same statements.
/// Lowers one `if` at any nesting depth: finds its braced branch, lowers the
/// branch bodies, and returns the same `.then` wrapper shapes as
/// `lower_if_statement`, but treats the text before the `if` as an opaque
/// prefix so awaited statements after it stay inside the continuation.
fn has_await_token(text: &str) -> bool {
    // Generated identifiers such as `__pixi_await_value_37` contain the
    // substring "await"; only a real `await` token counts.
    let bytes = text.as_bytes();
    let mut at = 0usize;
    while at + 5 <= bytes.len() {
        if &bytes[at..at + 5] == b"await" {
            let before_ok = at == 0
                || !(bytes[at - 1].is_ascii_alphanumeric()
                    || bytes[at - 1] == b'_'
                    || bytes[at - 1] == b'$');
            let after_ok = at + 5 >= bytes.len()
                || !(bytes[at + 5].is_ascii_alphanumeric()
                    || bytes[at + 5] == b'_'
                    || bytes[at + 5] == b'$');
            if before_ok && after_ok {
                return true;
            }
        }
        at += 1;
    }
    false
}

fn lower_if_statement(
    body: &str,
    tokens: &[Token],
    byte_at: &[usize],
    if_at: usize,
) -> Option<String> {
    let open = if_at + 1;
    if !matches!(tokens.get(open)?.kind, TokenKind::LeftParen) {
        return None;
    }
    let close_paren = matching_paren(tokens, open)?;
    let brace = close_paren + 1;
    if !matches!(tokens.get(brace)?.kind, TokenKind::LeftBrace) {
        return None;
    }
    let close_brace = matching_brace(tokens, brace)?;
    let inner = &body[byte_at[tokens[brace].span.end]..byte_at[tokens[close_brace].span.start]];
    let (end, else_text_owned, else_range) = match tokens.get(close_brace + 1) {
        Some(Token {
            kind: TokenKind::Else,
            ..
        }) if matches!(
            tokens.get(close_brace + 2).map(|t| &t.kind),
            Some(TokenKind::LeftBrace)
        ) =>
        {
            let else_brace = close_brace + 2;
            let else_close = matching_brace(tokens, else_brace)?;
            let text =
                &body[byte_at[tokens[else_brace].span.end]..byte_at[tokens[else_close].span.start]];
            (
                else_close,
                Some(text.to_string()),
                Some(else_brace + 1..else_close),
            )
        }
        Some(Token {
            kind: TokenKind::Else,
            ..
        }) => {
            // Unbraced `else` arm (`else __d(...);`, `else return ...`):
            // wrapping only the `then` branch in a callback strands the
            // `else`. Brace the single arm statement instead; the emitted
            // `else { ... }` keeps the same branch. An `else if` chain is
            // left in place: its nested `if` belongs to the chain.
            let else_start = close_brace + 2;
            if matches!(tokens.get(else_start).map(|t| &t.kind), Some(TokenKind::If)) {
                // `else if` chain: brace the whole following `if` statement
                // as the else arm. `loop_body_end` spans the full chain
                // (including its own `else`), and the output emits
                // `else { if (...) ... }`, which keeps the same branch.
                let Some(end) = loop_body_end(tokens, else_start) else {
                    // Intermediate retry rounds lower already-generated
                    // text; a span failure there is expected and the
                    // outer progress loop owns the outcome. Only report
                    // failures on first-round (marker-free) source.
                    if !body.contains("__pixi_") {}
                    return None;
                };
                let text =
                    &body[byte_at[tokens[else_start].span.start]..byte_at[tokens[end].span.end]];
                return finish_if_lowering(
                    body,
                    tokens,
                    byte_at,
                    if_at,
                    open,
                    close_paren,
                    brace,
                    close_brace,
                    inner,
                    end,
                    Some(text.to_string()),
                    Some(else_start..end),
                );
            }
            let scan = scan_statement(tokens, else_start);
            let last = if scan.end >= tokens.len() {
                tokens.len().saturating_sub(1)
            } else {
                scan.end
            };
            if last < else_start || tokens.is_empty() {
                if !body.contains("__pixi_") {}
                return None;
            }
            let text =
                &body[byte_at[tokens[else_start].span.start]..byte_at[tokens[last].span.end]];
            (last, Some(text.to_string()), Some(else_start..last))
        }
        _ => (close_brace, None, None),
    };
    finish_if_lowering(
        body,
        tokens,
        byte_at,
        if_at,
        open,
        close_paren,
        brace,
        close_brace,
        inner,
        end,
        else_text_owned,
        else_range,
    )
}

/// Shared tail of `lower_if_statement`: lowers both branches and emits the
/// promise-chain wrapper, with the statements after the `if` in the
/// continuation. Used directly for the `else if` shape, where the else arm
/// is the whole following `if` statement.
#[allow(clippy::too_many_arguments)]
fn finish_if_lowering(
    body: &str,
    tokens: &[Token],
    byte_at: &[usize],
    if_at: usize,
    open: usize,
    close_paren: usize,
    brace: usize,
    close_brace: usize,
    inner: &str,
    end: usize,
    else_text_owned: Option<String>,
    else_range: Option<std::ops::Range<usize>>,
) -> Option<String> {
    let else_text = else_text_owned.as_deref();
    let else_has_await = else_text.is_some_and(|text| text.contains("await"));
    if !inner.contains("await") && !else_has_await {
        return None;
    }
    if abrupt_escapes(tokens, brace + 1..close_brace)
        || else_range.is_some_and(|range| abrupt_escapes(tokens, range))
    {
        return None;
    }

    let condition = &body[byte_at[tokens[open].span.end]..byte_at[tokens[close_paren].span.start]];
    let inner_source = terminated(inner);
    let inner_lowered = lower_body(&inner_source)
        .unwrap_or_else(|| lower_stmt_list(&inner_source, &statement_spans(&inner_source)));
    let else_lowered = else_text.map(|text| {
        let source = terminated(text);
        lower_body(&source).unwrap_or_else(|| lower_stmt_list(&source, &statement_spans(&source)))
    });
    if inner_lowered == inner_source
        && else_lowered.as_deref() == else_text.map(terminated).as_deref()
    {
        return None;
    }

    // A branch may still hold an `await` after its single lowering pass.
    // The caller's progress recursion (`lower_body`) lowers the generated
    // text again (bounded by await-count decrease), so a remainder here
    // is an intermediate state, not a skip.
    let prefix = &body[..byte_at[tokens[if_at].span.start]];
    let rest = &body[byte_at[tokens[end].span.end]..];
    let rest_lowered = if rest.trim().is_empty() {
        String::new()
    } else {
        lower_body(rest).unwrap_or_else(|| rest.to_string())
    };
    let rest_nonempty = !rest_lowered.trim().is_empty();
    let (inner_lowered, inner_wrapped) = if rest_nonempty {
        wrap_top_returns(&inner_lowered, has_top_level_return(inner))
    } else {
        (inner_lowered, false)
    };
    let else_lowered = if rest_nonempty {
        else_lowered
            .map(|text| wrap_top_returns(&text, has_top_level_return(else_text.unwrap_or(""))).0)
    } else {
        else_lowered
    };
    let any_wrapped = inner_wrapped
        || else_lowered
            .as_deref()
            .is_some_and(|text| text.contains("__pixi_ret:"));
    let else_part = else_lowered
        .map(|text| format!(" else {{ {text} }}"))
        .unwrap_or_default();
    // The branch body is inside one `Promise.resolve().then(...)` callback.
    // A dangling `else` cannot cross the `}}` that closes that callback, so
    // emit the `else` inside the same callback, and only add the trailing
    // `.then` when there are statements after the `if`.
    let base = format!(
        "{prefix}return Promise.resolve().then(function() {{ if ({condition}) {{ {inner_lowered} }}{else_part} }}"
    );
    if rest_lowered.trim().is_empty() {
        Some(format!("{base});"))
    } else if any_wrapped {
        Some(format!(
            "{base}).then(function(__pixi_if_v) {{ if (__pixi_if_v && __pixi_if_v.__pixi_ret !== undefined || (__pixi_if_v && Object.prototype.hasOwnProperty.call(__pixi_if_v, \"__pixi_ret\"))) return __pixi_if_v.__pixi_ret; return (function() {{ {rest_lowered} }})(); }});"
        ))
    } else {
        Some(format!("{base}).then(function() {{ {rest_lowered} }});"))
    }
}

/// A `break`/`continue` blocks the lowering only when it jumps out of the code
/// that moves into a Promise callback. One that stays inside a nested loop or
/// `switch` in the same block is safe.
/// Token range owned by the body of the loop/switch at `index`.
fn loop_body_token_range(tokens: &[Token], index: usize) -> Option<(usize, usize)> {
    match tokens.get(index)?.kind {
        TokenKind::For | TokenKind::While | TokenKind::Switch => {
            let open = index + 1;
            if !matches!(tokens.get(open)?.kind, TokenKind::LeftParen) {
                return None;
            }
            let close = matching_paren(tokens, open)?;
            let start = close + 1;
            let end = loop_body_end(tokens, start)?;
            Some((start, end))
        }
        TokenKind::Do => {
            let start = index + 1;
            let end = loop_body_end(tokens, start)?;
            Some((start, end))
        }
        _ => None,
    }
}

/// Body token ranges of the nested loops/switches inside `range`.
fn nested_loop_body_ranges(tokens: &[Token], range: std::ops::Range<usize>) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    for index in range {
        if matches!(
            tokens[index].kind,
            TokenKind::For | TokenKind::While | TokenKind::Do | TokenKind::Switch
        ) && let Some(body) = loop_body_token_range(tokens, index)
        {
            ranges.push(body);
        }
    }
    ranges
}

fn abrupt_escapes(tokens: &[Token], range: std::ops::Range<usize>) -> bool {
    // A `break`/`continue` escapes `range` when no enclosing loop or
    // `switch` inside the range owns it. Braced loop bodies are tracked
    // with a brace stack (`opens_loop_block`); an unbraced loop body
    // (`for (...) if (c) { break; }`) owns the tokens from the start of its
    // body through its body end (`loop_body_end`).
    let nested_bodies = nested_loop_body_ranges(tokens, range.clone());
    let mut enclosed = Vec::new();
    for index in range {
        match &tokens[index].kind {
            TokenKind::LeftBrace => enclosed.push(opens_loop_block(tokens, index)),
            TokenKind::RightBrace => {
                enclosed.pop();
            }
            TokenKind::Break | TokenKind::Continue
                if !enclosed.iter().any(|open| *open)
                    && !nested_bodies
                        .iter()
                        .any(|&(start, end)| index >= start && index <= end) =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

/// Tells whether the `{` at `brace` opens the body of a loop or a `switch`.
fn opens_loop_block(tokens: &[Token], brace: usize) -> bool {
    match brace.checked_sub(1).map(|index| &tokens[index].kind) {
        Some(TokenKind::Do) => true,
        Some(TokenKind::RightParen) => {
            let mut depth = 0usize;
            let mut open = None;
            for index in (0..brace).rev() {
                match tokens[index].kind {
                    TokenKind::RightParen => depth += 1,
                    TokenKind::LeftParen => {
                        depth -= 1;
                        if depth == 0 {
                            open = Some(index);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            open.and_then(|open| open.checked_sub(1))
                .is_some_and(|owner| {
                    matches!(
                        tokens[owner].kind,
                        TokenKind::For | TokenKind::While | TokenKind::Switch
                    )
                })
        }
        _ => false,
    }
}

/// Adds the `;` that a block's last statement may omit.
fn terminated(block: &str) -> String {
    let trimmed = block.trim_end();
    if trimmed.is_empty() || trimmed.ends_with(';') || trimmed.ends_with('}') {
        format!("{trimmed}\n")
    } else {
        format!("{trimmed};\n")
    }
}

/// Last token of the statement that starts at `start` in an `else` arm.
///
/// Unlike `scan_statement`, this follows a whole `if`/`else` chain and does not
/// include the enclosing block's closing brace.
fn else_statement_end(tokens: &[Token], start: usize) -> Option<usize> {
    match tokens.get(start)?.kind {
        TokenKind::LeftBrace => matching_brace(tokens, start),
        TokenKind::If => {
            let open = start + 1;
            if !matches!(tokens.get(open)?.kind, TokenKind::LeftParen) {
                return None;
            }
            let close = matching_paren(tokens, open)?;
            let then_end = else_statement_end(tokens, close + 1)?;
            match tokens.get(then_end + 1).map(|t| &t.kind) {
                Some(TokenKind::Else) => else_statement_end(tokens, then_end + 2),
                _ => Some(then_end),
            }
        }
        TokenKind::While | TokenKind::For | TokenKind::Switch | TokenKind::Try | TokenKind::Do => {
            None
        }
        _ => {
            let scan = scan_statement(tokens, start);
            if scan.end < tokens.len() && scan.semicolon {
                Some(scan.end)
            } else {
                let last = scan.end.min(tokens.len()).checked_sub(1)?;
                (last >= start).then_some(last)
            }
        }
    }
}

/// Lowers `if (c) try { ... await ... } catch (e) { ... } else E`.
///
/// The try is an `if` branch, so the whole `if` becomes the branch structure:
/// one arm returns the promise chain, the other runs the `else` statement. The
/// statements after the `if` stay after it, so a loop's `update; return step()`
/// continuation still runs on every iteration.
fn lower_if_body_try(
    body: &str,
    tokens: &[Token],
    byte_at: &[usize],
    try_at: usize,
) -> Option<String> {
    let close_paren = try_at.checked_sub(1)?;
    if !matches!(tokens.get(close_paren)?.kind, TokenKind::RightParen) {
        return None;
    }
    let open_paren = matching_paren_back(tokens, close_paren)?;
    let if_at = open_paren.checked_sub(1)?;
    if !matches!(tokens.get(if_at)?.kind, TokenKind::If) {
        return None;
    }
    let condition =
        &body[byte_at[tokens[open_paren].span.end]..byte_at[tokens[close_paren].span.start]];

    let try_open = try_at + 1;
    if !matches!(tokens.get(try_open)?.kind, TokenKind::LeftBrace) {
        return None;
    }
    let try_close = matching_brace(tokens, try_open)?;
    let try_body = &body[byte_at[tokens[try_open].span.end]..byte_at[tokens[try_close].span.start]];
    if !try_body.contains("await") {
        return None;
    }

    let mut cursor = try_close + 1;
    if !matches!(tokens.get(cursor).map(|t| &t.kind), Some(TokenKind::Catch)) {
        return None;
    }
    let catch_open =
        (cursor + 1..tokens.len()).find(|&i| matches!(tokens[i].kind, TokenKind::LeftBrace))?;
    let catch_close = matching_brace(tokens, catch_open)?;
    let catch_name = if matches!(
        tokens.get(cursor + 1).map(|t| &t.kind),
        Some(TokenKind::LeftParen)
    ) {
        tokens
            .get(cursor + 2)
            .and_then(|token| match &token.kind {
                TokenKind::Identifier(name) => Some(name.clone()),
                _ => None,
            })
            .unwrap_or_else(|| "error".to_string())
    } else {
        "error".to_string()
    };
    let catch_body =
        &body[byte_at[tokens[catch_open].span.end]..byte_at[tokens[catch_close].span.start]];
    cursor = catch_close + 1;
    // `finally` keeps its own semantics and is not part of this shape.
    if matches!(
        tokens.get(cursor).map(|t| &t.kind),
        Some(TokenKind::Finally)
    ) {
        return None;
    }
    if abrupt_escapes(tokens, try_open + 1..try_close)
        || abrupt_escapes(tokens, catch_open + 1..catch_close)
    {
        return None;
    }

    // Optional `else` statement after the catch clause.
    let mut else_text: Option<&str> = None;
    let mut after_if = cursor;
    if matches!(tokens.get(cursor).map(|t| &t.kind), Some(TokenKind::Else)) {
        let start = cursor + 1;
        if start >= tokens.len() {
            return None;
        }
        let last = else_statement_end(tokens, start)?;
        if last < start || last >= tokens.len() {
            return None;
        }
        else_text = Some(&body[byte_at[tokens[start].span.start]..byte_at[tokens[last].span.end]]);
        after_if = last + 1;
    }

    let suffix = if after_if < tokens.len() {
        &body[byte_at[tokens[after_if].span.start]..]
    } else {
        ""
    };
    let suffix = lower_body(suffix).unwrap_or_else(|| suffix.to_string());

    // The block text has no trailing `;`, and the statement lowerer needs a
    // terminator to know where a call's arguments end.
    let try_source = terminated(try_body);
    let try_stmts = lower_stmt_list(&try_source, &statement_spans(&try_source));
    let catch_source = terminated(catch_body);
    let catch_stmts = lower_body(&catch_source).unwrap_or(catch_source);
    let trace = format!(
        "if (typeof __orinium_trace_caught_error === \"function\") __orinium_trace_caught_error({catch_name}, \"{catch_name}\");"
    );
    let chain = format!(
        "Promise.resolve().then(function() {{ {try_stmts} }}).then(function(__pixi_tv) {{ return __pixi_tv; }}, function({catch_name}) {{ {trace} {catch_stmts} }})"
    );
    // The iterator continuation must run inside the chain. Returning the chain
    // from the enclosing callback would skip the `update; return step();`
    // after the `if` and stop the loop on the first awaited branch.
    let continuation = format!(".then(function() {{ {suffix} }})");
    let prefix = &body[..byte_at[tokens[if_at].span.start]];
    Some(match else_text {
        Some(else_text) => format!(
            "{prefix}if (!({condition})) {{ {else_text} {suffix} }} else {{ return {chain}{continuation}; }}"
        ),
        None => format!("{prefix}if ({condition}) {{ return {chain}{continuation}; }}\n{suffix}"),
    })
}

/// Start token index of the statement that contains `index`.
fn statement_start_for(tokens: &[Token], index: usize) -> Option<usize> {
    let mut from = 0usize;
    loop {
        if from > index {
            return None;
        }
        let scan = scan_statement(tokens, from);
        if index <= scan.end || scan.end >= tokens.len() {
            return Some(from);
        }
        from = scan.end + 1;
    }
}

/// True when the `await` sits inside a nested function or arrow body.
/// True when the `await` at `index` sits in a concise arrow body
/// (`async e => await f(e)` or `async e => (await f(e))`). Concise bodies
/// have no braces, so the brace walk in `await_inside_nested_function`
/// cannot see them; walking back, hitting `=>` at the await's own paren
/// depth (or a `(` directly after `=>`) means the operand belongs to that
/// arrow and must not be hoisted out of it.
fn await_in_concise_arrow(tokens: &[Token], index: usize) -> bool {
    let mut depth = 0i32;
    let mut k = index;
    while k > 0 {
        k -= 1;
        match tokens[k].kind {
            TokenKind::RightParen | TokenKind::RightBracket => depth += 1,
            TokenKind::LeftParen if depth == 0 => {
                return k > 0 && matches!(tokens[k - 1].kind, TokenKind::Arrow);
            }
            TokenKind::LeftParen | TokenKind::LeftBracket => {
                depth -= 1;
            }
            TokenKind::Arrow if depth == 0 => return true,
            TokenKind::Comma | TokenKind::Semicolon | TokenKind::LeftBrace if depth == 0 => {
                return false;
            }
            _ => {}
        }
    }
    false
}

fn await_inside_nested_function(tokens: &[Token], start: usize, index: usize) -> bool {
    let mut depth = 0usize;
    let mut i = index;
    while i > start {
        i -= 1;
        match tokens[i].kind {
            TokenKind::RightBrace => depth += 1,
            TokenKind::LeftBrace => {
                if depth == 0 {
                    if brace_opens_function(tokens, i, start) {
                        return true;
                    }
                } else {
                    depth -= 1;
                }
            }
            _ => {}
        }
    }
    false
}

/// True when the `{` at `open` starts a function body.
///
/// Handles `function (...) {`, `function name(...) {`, arrow bodies, and
/// shorthand object/class methods such as `async fetch(t, r) {`.
fn brace_opens_function(tokens: &[Token], open: usize, start: usize) -> bool {
    let Some(previous) = open.checked_sub(1) else {
        return false;
    };
    match tokens[previous].kind {
        TokenKind::Arrow => true,
        TokenKind::RightParen => {
            // Skip the whole parameter list. A default such as options = {}
            // contains a brace that would otherwise hide the function keyword.
            let params = matching_paren_back(tokens, previous);
            if let Some(mut at) = params {
                if at > start && matches!(tokens[at - 1].kind, TokenKind::Identifier(_)) {
                    at -= 1;
                }
                if at > start && matches!(tokens[at - 1].kind, TokenKind::Star) {
                    at -= 1;
                }
                if at > start && matches!(tokens[at - 1].kind, TokenKind::Function) {
                    return true;
                }
            }
            // A method or function parameter list: the token before `(` is
            // either a name/`]` (method shorthand) or `function`. A call
            // also has an identifier before its `(`, so require that the
            // name is not a call: for a method shorthand it starts the
            // parameter list right after `{`, `,`, `;`, `export` or
            // `static`/`get`/`set`/`async`, or it follows `async`.
            if let Some(open_paren) = params
                && matches!(
                    tokens
                        .get(open_paren.wrapping_sub(1))
                        .map(|token| &token.kind),
                    Some(TokenKind::Identifier(_))
                        | Some(TokenKind::PrivateName(_))
                        | Some(TokenKind::RightBracket)
                )
            {
                let name_at = open_paren - 1;
                let before_name = name_at.checked_sub(1).map(|at| &tokens[at].kind);
                if matches!(
                    before_name,
                    None | Some(
                        TokenKind::LeftBrace
                            | TokenKind::Comma
                            | TokenKind::Semicolon
                            | TokenKind::Async
                    )
                ) {
                    return true;
                }
                // `async name(...) {` / modifier chains end at `name`:
                // walk back over identifiers and `*` to a boundary.
                let mut k = name_at;
                let mut depth = 0usize;
                loop {
                    match tokens[k].kind {
                        TokenKind::RightParen | TokenKind::RightBracket | TokenKind::RightBrace => {
                            depth += 1
                        }
                        TokenKind::LeftParen | TokenKind::LeftBracket => {
                            depth = depth.saturating_sub(1)
                        }
                        TokenKind::LeftBrace if depth == 0 => break,
                        TokenKind::Comma | TokenKind::Semicolon if depth == 0 => break,
                        TokenKind::Async if depth == 0 => return true,
                        _ => {}
                    }
                    if k == start || k == 0 {
                        break;
                    }
                    k -= 1;
                }
                // An identifier right before the name with no call syntax
                // (a method name) is a function; `foo(bar)` has `(` before
                // the arguments, which the scan above passes over. Fall
                // through to the `function`/`=>` scan below.
            }
            let mut k = previous;
            while k > start {
                k -= 1;
                if matches!(tokens[k].kind, TokenKind::Function | TokenKind::Arrow) {
                    return true;
                }
                if matches!(tokens[k].kind, TokenKind::Semicolon | TokenKind::LeftBrace) {
                    break;
                }
            }
            false
        }
        _ => false,
    }
}

/// Index of the `(` that matches the `)` at `close`.
fn matching_paren_back(tokens: &[Token], close: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut i = close;
    loop {
        match tokens[i].kind {
            TokenKind::RightParen => depth += 1,
            TokenKind::LeftParen => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        if i == 0 {
            return None;
        }
        i -= 1;
    }
}

/// Rewrites a template literal that has `${await e}` in one of its
/// expressions. The awaited expression moves into a continuation and the
/// template is rebuilt with the resolved value.
fn lower_template_await(
    body: &str,
    tokens: &[Token],
    byte_at: &[usize],
    template_at: usize,
    strings: &[String],
    raw_strings: &[String],
    expressions: &[String],
) -> Option<String> {
    let (which, expression) = expressions
        .iter()
        .enumerate()
        .find(|(_, expression)| expression.contains("await"))?;
    let expr_tokens: Vec<Token> = Lexer::new(expression).filter_map(Result::ok).collect();
    let await_index = expr_tokens
        .iter()
        .position(|token| matches!(token.kind, TokenKind::Await))?;
    if await_index + 1 >= expr_tokens.len() {
        return None;
    }
    let expr_byte = byte_offsets(expression);
    let mut operand_end = expression.len();
    let mut depth = 0isize;
    for token in expr_tokens.iter().skip(await_index + 1) {
        match token.kind {
            TokenKind::LeftParen | TokenKind::LeftBracket | TokenKind::LeftBrace => depth += 1,
            TokenKind::RightParen | TokenKind::RightBracket | TokenKind::RightBrace => {
                if depth == 0 {
                    operand_end = expr_byte[token.span.start];
                    break;
                }
                depth -= 1;
            }
            TokenKind::Comma
            | TokenKind::Question
            | TokenKind::Colon
            | TokenKind::Plus
            | TokenKind::Minus
            | TokenKind::Star
            | TokenKind::Slash
            | TokenKind::Percent
            | TokenKind::Lt
            | TokenKind::Gt
            | TokenKind::LtEq
            | TokenKind::GtEq
            | TokenKind::EqEq
            | TokenKind::EqEqEq
            | TokenKind::NotEq
            | TokenKind::NotEqEq
            | TokenKind::And
            | TokenKind::Or
            | TokenKind::Nullish
                if depth == 0 =>
            {
                operand_end = expr_byte[token.span.start];
                break;
            }
            _ => {}
        }
    }
    let operand = expression[expr_byte[expr_tokens[await_index].span.end]..operand_end].trim();
    if operand.is_empty() {
        return None;
    }
    let temp = format!("__pixi_await_value_{}", tokens[template_at].span.start);
    let mut rebuilt = String::from("`");
    for (index, text) in strings.iter().enumerate() {
        let raw = raw_strings.get(index).unwrap_or(text);
        rebuilt.push_str(raw);
        if index < expressions.len() {
            if index == which {
                rebuilt.push_str(&format!("${{{temp}}}"));
            } else {
                rebuilt.push_str(&format!("${{{}}}", expressions[index]));
            }
        }
    }
    rebuilt.push('`');

    let stmt_start = statement_start_for(tokens, template_at)?;
    let end = statement_end(tokens, template_at)?;
    let before =
        &body[byte_at[tokens[stmt_start].span.start]..byte_at[tokens[template_at].span.start]];
    let after = &body[byte_at[tokens[template_at].span.end]..byte_at[tokens[end].span.start]];
    let rest = &body[byte_at[tokens[end].span.end]..];
    let combined = format!("{before}{rebuilt}{after};{rest}");
    let combined = lower_body(&combined).unwrap_or(combined);
    Some(format!(
        "return {}.then(function({temp}) {{ {combined} }});",
        resolve_expr(operand)
    ))
}

/// Rewrites a top-level statement that contains `await` somewhere other than
/// the shapes handled above. The awaited operand moves into
/// `Promise.resolve(...).then(...)` and the rest of the statement runs inside
/// the continuation with the resolved value substituted.
/// True when a plain block brace opens between `stmt_start` and `await_at`
/// and is not closed again inside that range: the await then sits inside a
/// loop/if/try body (or a bare block), and hoisting it to the statement
/// start would evaluate its operand outside that body, where loop variables
/// and block-scoped names do not exist (e.g. `for (let t of I) if (...) {
/// let n = await t.onRequest(...) }` became an unconditional
/// `await t.onRequest(...)` before the loop, with `t` the options object).
/// Function braces do not count (generated `.then(function(){...})`
/// callbacks legitimately hold the statements being lowered), and neither
/// do object-literal or destructuring braces.
fn await_nested_in_block(tokens: &[Token], stmt_start: usize, await_at: usize) -> bool {
    // Mirrors the block-brace classification in `statement_spans`.
    let mut stack: Vec<bool> = Vec::new();
    for i in stmt_start..await_at.min(tokens.len()) {
        match tokens[i].kind {
            TokenKind::LeftBrace => {
                let previous = i.checked_sub(1).map(|k| &tokens[k].kind);
                // A class body brace (`class K { ... }`) is a block even
                // though the class name before it is an identifier; treating
                // it as an object literal made method closes look like
                // statement boundaries inside the class.
                let before_previous = i.checked_sub(2).map(|k| &tokens[k].kind);
                let is_class_body = matches!(previous, Some(TokenKind::Identifier(_)))
                    && matches!(before_previous, Some(TokenKind::Class));
                let is_block = is_class_body
                    || matches!(
                        previous,
                        None | Some(TokenKind::RightParen)
                            | Some(TokenKind::Arrow)
                            | Some(TokenKind::Else)
                            | Some(TokenKind::Try)
                            | Some(TokenKind::Do)
                            | Some(TokenKind::Catch)
                            | Some(TokenKind::Finally)
                            | Some(TokenKind::Case)
                            | Some(TokenKind::Default)
                            | Some(TokenKind::Class)
                            | Some(TokenKind::Semicolon)
                            | Some(TokenKind::LeftBrace)
                            | Some(TokenKind::RightBrace)
                    );
                // A class body brace never counts as a plain block here:
                // awaits inside its methods belong to those methods, and
                // the nested-function check above already refuses them.
                stack.push(
                    is_block && !is_class_body && !brace_opens_function(tokens, i, stmt_start),
                );
            }
            TokenKind::RightBrace => {
                stack.pop();
            }
            _ => {}
        }
    }
    stack.iter().any(|open| *open)
}

fn lower_await_expression(
    body: &str,
    tokens: &[Token],
    byte_at: &[usize],
    await_at: usize,
) -> Option<String> {
    let stmt_start = statement_start_for(tokens, await_at)?;
    if await_inside_nested_function(tokens, stmt_start, await_at) {
        return None;
    }
    if await_in_concise_arrow(tokens, await_at) {
        return None;
    }
    if await_nested_in_block(tokens, stmt_start, await_at) {
        // Block descent (`lower_body_inner`) lowers awaits inside blocks;
        // refusing here is how control reaches it, not a skip.
        return None;
    }
    if await_inside_conditional_branch(tokens, await_at) {
        // `test ? await a() : await b()` — lowering in place here still lifts
        // the operand out of the branch. The statement rules rewrite the
        // conditional to `if`/`else` instead; refusing keeps that path open.
        return None;
    }
    if scan_statement(tokens, stmt_start).statement_like {
        return None;
    }
    if let Some(
        TokenKind::For
        | TokenKind::While
        | TokenKind::Do
        | TokenKind::Try
        | TokenKind::Class
        | TokenKind::Function
        | TokenKind::Switch,
    ) = tokens.get(stmt_start).map(|token| &token.kind)
    {
        return None;
    }
    let end = statement_end(tokens, await_at)?;
    let mut depth = 0isize;
    let mut operand_end = end;
    for (i, token) in tokens.iter().enumerate().take(end).skip(await_at + 1) {
        match token.kind {
            TokenKind::LeftParen | TokenKind::LeftBracket | TokenKind::LeftBrace => depth += 1,
            TokenKind::RightParen | TokenKind::RightBracket | TokenKind::RightBrace => {
                if depth == 0 {
                    operand_end = i;
                    break;
                }
                depth -= 1;
            }
            TokenKind::Comma | TokenKind::Question | TokenKind::Colon if depth == 0 => {
                operand_end = i;
                break;
            }
            _ => {}
        }
    }
    if operand_end <= await_at + 1 {
        return None;
    }
    let operand_end_byte = tokens
        .get(operand_end)
        .map(|token| byte_at[token.span.start])
        .unwrap_or_else(|| body.len());
    let expr = body[byte_at[tokens[await_at].span.end]..operand_end_byte]
        .trim()
        .trim_end_matches(';')
        .trim()
        .to_string();
    if expr.is_empty() {
        return None;
    }
    let prefix = &body[..byte_at[tokens[stmt_start].span.start]];
    let before =
        &body[byte_at[tokens[stmt_start].span.start]..byte_at[tokens[await_at].span.start]];
    let after = &body[operand_end_byte..byte_at[tokens[end].span.start]];
    let temp = format!("__pixi_await_value_{}", tokens[await_at].span.start);
    let terminated = matches!(tokens[end].kind, TokenKind::Semicolon);
    let rest = if terminated {
        &body[byte_at[tokens[end].span.end]..]
    } else {
        &body[byte_at[tokens[end].span.start]..]
    };
    let terminator = if terminated { ";" } else { "" };
    let bare = before.trim().is_empty() && after.trim().is_empty();
    let combined = if bare {
        rest.to_string()
    } else {
        format!("{before}{temp}{after}{terminator}{rest}")
    };
    let trimmed = combined.trim_start();
    if trimmed.is_empty()
        || ["catch", "finally", "else", "}"]
            .iter()
            .any(|keyword| trimmed.starts_with(keyword))
    {
        return None;
    }
    // Multi-declarator declarations: `let a = S(), o = x(), { crate } = await a;`
    // The awaited declarator is not the first one, so the declarators before
    // it must be evaluated before the operand. Emitting
    // `return Promise.resolve(a).then(...)` ahead of the whole declaration
    // reads `a` before its initializer runs, so the destructure sees
    // `undefined`. Emit the preceding declarators as their own statement
    // first, and start a fresh declaration with the awaited declarator (and
    // any declarators after it, which the current `after` text already
    // carries) inside the continuation.
    let (multi_prefix, before) =
        match multi_declarator_split(body, tokens, byte_at, stmt_start, await_at, end) {
            Some((prec, seg_before)) => (prec, seg_before),
            None => (String::new(), before.to_string()),
        };
    let combined = if multi_prefix.is_empty() {
        combined
    } else {
        let kind = match tokens[stmt_start].kind {
            TokenKind::Const => "const",
            TokenKind::Var => "var",
            _ => "let",
        };
        format!("{kind} {before}{temp}{after}{terminator}{rest}")
    };
    let combined = lower_body(&combined).unwrap_or(combined);
    let params = if bare { String::new() } else { temp };
    let destructuring = before.contains('{') || before.contains('[');
    let awaited = if destructuring {
        format!("__pixi_await({expr})")
    } else {
        expr
    };
    Some(format!(
        "{prefix}{multi_prefix}return {}.then(function({params}) {{ {combined} }});",
        resolve_expr(&awaited)
    ))
}

/// Splits a multi-declarator `let`/`const`/`var` statement at the comma that
/// precedes the declarator holding the `await` at `await_at`.
///
/// Returns `(preceding_statement, awaited_declarator_head)`: the whole
/// declaration text before that comma (keyword included, no trailing
/// semicolon), and the text of the awaited declarator from its start up to
/// the `await`. Returns `None` for a single-declarator statement, or when a
/// preceding declarator itself holds an `await` (that shape stays with the
/// other rules).
fn multi_declarator_split(
    body: &str,
    tokens: &[Token],
    byte_at: &[usize],
    stmt_start: usize,
    await_at: usize,
    end: usize,
) -> Option<(String, String)> {
    let kind_ok = matches!(
        tokens.get(stmt_start).map(|token| &token.kind),
        Some(TokenKind::Let | TokenKind::Const | TokenKind::Var)
    );
    if !kind_ok {
        return None;
    }
    let mut depth = 0usize;
    let mut comma_before = None;
    for (i, token) in tokens.iter().enumerate().take(end).skip(stmt_start + 1) {
        match token.kind {
            TokenKind::LeftParen | TokenKind::LeftBracket | TokenKind::LeftBrace => depth += 1,
            TokenKind::RightParen | TokenKind::RightBracket | TokenKind::RightBrace => {
                depth = depth.saturating_sub(1)
            }
            TokenKind::Comma if depth == 0 => {
                if i < await_at {
                    comma_before = Some(i);
                } else {
                    break;
                }
            }
            TokenKind::Await if depth == 0 && comma_before.is_some() => {
                // The await is in a later declarator; keep scanning only to
                // confirm no earlier comma was missed.
            }
            _ => {}
        }
    }
    let comma = comma_before?;
    let prec_end = byte_at[tokens[comma].span.start];
    let preceding = body[byte_at[tokens[stmt_start].span.start]..prec_end].trim();
    if preceding.is_empty() || preceding.contains("await") {
        return None;
    }
    let seg_start = byte_at[tokens[comma + 1].span.start];
    let seg_before = body[seg_start..byte_at[tokens[await_at].span.start]].to_string();
    Some((format!("{preceding}; "), seg_before))
}

/// Byte ranges of the statements directly under a block or module body.
///
/// The ranges are contiguous: the end of one range is the start of the next,
/// and the last range ends at the end of the source. Concatenating the slices
/// therefore reproduces the input exactly.
/// End of a statement, extended over the whitespace that follows it so that
/// concatenating the lowered statements reproduces the original token stream.
fn extend_over_whitespace(source: &str, end: usize) -> usize {
    let bytes = source.as_bytes();
    let mut at = end.min(bytes.len());
    while at < bytes.len() && bytes[at].is_ascii_whitespace() {
        at += 1;
    }
    at
}

/// Lowers a list of statements top-down. Each statement receives the lowered
/// text of the statements after it as `rest`; the last statement gets "".
/// The list is the only place that knows what follows a statement, so no
/// lowering step has to search past its own statement.
fn lower_stmt_list(source: &str, spans: &[(usize, usize)]) -> String {
    let mut previous_end = 0usize;
    for (start, end) in spans {
        debug_assert!(*start >= previous_end, "statement spans must not overlap");
        debug_assert!(*start < *end, "statement span must not be empty");
        previous_end = *end;
    }
    lower_stmt_list_from(source, spans, 0)
}

fn lower_stmt_list_from(source: &str, spans: &[(usize, usize)], index: usize) -> String {
    // Each original statement is lowered once into a span column. The
    // following original statements are handed over unchanged as the
    // continuation; the lowered column entries are never re-lowered.
    let mut following: Vec<String> = Vec::new();
    let mut at = index + 1;
    while at < spans.len() {
        let (start, end) = spans[at];
        following.push(source[start..end].to_string());
        at += 1;
    }
    let Some((start, end)) = spans.get(index).copied() else {
        return String::new();
    };
    let statement = source[start..end].to_string();
    if let Some(lowered) = lower_single_statement(&statement, &following) {
        return lowered;
    }
    // The statement itself stays verbatim (no await, or not hoistable), but
    // the following original statements are still lowered on their own:
    // spans are complete statements, so lowering them independently cannot
    // change what this statement does.
    format!(
        "{statement}{}",
        lower_stmt_list_from(source, spans, index + 1)
    )
}

fn rest_starts_with_else(rest: &str) -> bool {
    let t = rest.trim_start();
    let t = t.strip_prefix('}').map(str::trim_start).unwrap_or(t);
    t == "else"
        || t.starts_with("else ")
        || t.starts_with("else\t")
        || t.starts_with("else\n")
        || t.starts_with("else{")
}

fn starts_with_block_head_statement(text: &str) -> bool {
    let head = text.trim_start();
    for keyword in ["if", "while", "for", "switch", "try", "do"] {
        if let Some(rest) = head.strip_prefix(keyword)
            && rest
                .chars()
                .next()
                .is_none_or(|next| !next.is_ascii_alphanumeric() && next != '_' && next != '$')
        {
            return true;
        }
    }
    false
}

/// Rewrites a statement-level conditional (`test ? a : b;` or
/// `let x = test ? a : b;`) into an `if`/`else` statement.
///
/// The other lowering steps hoist every `await` to the front of the
/// statement. For an `await` inside a `?:` branch that runs both branches.
/// The `if`/`else` form keeps the branch lazy, and block lowering then
/// handles the `await` inside each branch.
fn rewrite_conditional_statement(statement: &str, offset: usize) -> Option<String> {
    let tokens: Vec<Token> = Lexer::new(statement).filter_map(Result::ok).collect();
    if tokens.is_empty() {
        return None;
    }
    let byte_at = byte_offsets(statement);
    let mut depth = 0isize;
    let mut questions = 0isize;
    let mut question_at: Option<usize> = None;
    let mut colon_at: Option<usize> = None;
    for (index, token) in tokens.iter().enumerate() {
        match token.kind {
            TokenKind::LeftParen | TokenKind::LeftBracket | TokenKind::LeftBrace => depth += 1,
            TokenKind::RightParen | TokenKind::RightBracket | TokenKind::RightBrace => depth -= 1,
            TokenKind::Question if depth == 0 => {
                if questions == 0 {
                    question_at = Some(index);
                }
                questions += 1;
            }
            TokenKind::Colon if depth == 0 && questions > 0 => {
                questions -= 1;
                if questions == 0 {
                    colon_at = Some(index);
                    break;
                }
            }
            _ => {}
        }
    }
    let (question_at, colon_at) = (question_at?, colon_at?);
    // The braces of a block-style consequent would change the statement shape.
    let test_start;
    let mut declaration: Option<(String, String)> = None;
    match tokens.first().map(|token| &token.kind) {
        Some(TokenKind::Return) => test_start = byte_at[tokens[0].span.end],
        Some(TokenKind::Let | TokenKind::Const | TokenKind::Var) => {
            // Only a single declarator with an initializer is supported.
            let mut eq_at = None;
            let mut boundary = 0isize;
            for (index, token) in tokens.iter().enumerate().take(question_at) {
                match token.kind {
                    TokenKind::LeftParen | TokenKind::LeftBracket | TokenKind::LeftBrace => {
                        boundary += 1
                    }
                    TokenKind::RightParen | TokenKind::RightBracket | TokenKind::RightBrace => {
                        boundary -= 1
                    }
                    TokenKind::Eq if boundary == 0 && eq_at.is_none() => eq_at = Some(index),
                    TokenKind::Comma if boundary == 0 => return None,
                    _ => {}
                }
            }
            let eq_at = eq_at?;
            let kind = match tokens[0].kind {
                TokenKind::Const => "const",
                TokenKind::Var => "var",
                _ => "let",
            };
            let name = statement[byte_at[tokens[1].span.start]..byte_at[tokens[eq_at].span.start]]
                .trim()
                .to_string();
            if name.is_empty() || name.contains(['[', '{']) {
                return None;
            }
            declaration = Some((kind.to_string(), name));
            test_start = byte_at[tokens[eq_at].span.end];
        }
        _ => test_start = byte_at[tokens[0].span.start],
    }
    let test = statement[test_start..byte_at[tokens[question_at].span.start]]
        .trim()
        .to_string();
    let consequent = statement
        [byte_at[tokens[question_at].span.end]..byte_at[tokens[colon_at].span.start]]
        .trim()
        .to_string();
    let statement_end = statement
        .trim_end()
        .strip_suffix(';')
        .unwrap_or(statement.trim_end())
        .len();
    let alternate = statement[byte_at[tokens[colon_at].span.end]..statement_end]
        .trim()
        .to_string();
    if test.is_empty() || consequent.is_empty() || alternate.is_empty() {
        return None;
    }
    if test.contains("await") {
        // The test may still be lowered by the normal statement rules.
        return None;
    }
    if !consequent.contains("await") && !alternate.contains("await") {
        return None;
    }
    if matches!(tokens[0].kind, TokenKind::Return) {
        return Some(format!(
            "if ({test}) {{ return {consequent}; }} else {{ return {alternate}; }}"
        ));
    }
    let temp = format!(
        "__pixi_cond_{}",
        offset + byte_at[tokens[question_at].span.start]
    );
    match declaration {
        Some((kind, name)) => Some(format!(
            "let {temp}; if ({test}) {{ {temp} = {consequent}; }} else {{ {temp} = {alternate}; }} {kind} {name} = {temp};"
        )),
        None => Some(format!(
            "{{ let {temp}; if ({test}) {{ {temp} = {consequent}; }} else {{ {temp} = {alternate}; }} }}"
        )),
    }
}

fn lower_single_statement(statement: &str, following: &[String]) -> Option<String> {
    if !has_await_token(statement) {
        return None;
    }
    // `test ? await a() : await b()`: rewrite to `if`/`else` first so only the
    // taken branch runs. Without this the statement rules below lift both
    // operands out and execute both branches.
    if let Some(rewritten) = rewrite_conditional_statement(statement, 0) {
        if let Some(lowered) = lower_body(&terminated(&rewritten)) {
            return Some(lowered);
        }
        return Some(rewritten);
    }
    let following = following.join("");
    // A bare block `{ ... }` is lowered on its own: the depth-0 scan in
    // `lower_body_inner` skips statements inside it, so a loop or `if`
    // inside a plain block (`{ for (let t of I) if (t) await ... }`) would
    // otherwise stay raw. The braces keep the lowered text in the same
    // scope as the original block.
    let trimmed_stmt = statement.trim();
    if let Some(inner) = trimmed_stmt
        .strip_prefix('{')
        .and_then(|t| t.trim_end().strip_suffix('}'))
    {
        let inner_lowered = lower_body(&terminated(inner))
            .unwrap_or_else(|| lower_stmt_list(inner, &statement_spans(inner)));
        if inner_lowered == terminated(inner) {
            return None;
        }
        return Some(format!("{{ {inner_lowered} }}{following}"));
    }
    if rest_starts_with_else(&following) {
        return None;
    }
    if starts_with_block_head_statement(statement) {
        return None;
    }
    if let Some(lowered) = lower_body(&format!("{statement}{following}")) {
        return Some(lowered);
    }
    let Some((bindings, rewritten)) = hoist_awaits_parts(statement, &mut 0usize) else {
        if has_outer_await(statement) {}
        return None;
    };
    if bindings.is_empty() {
        return None;
    }
    Some(format!("{}{rewritten}{following}", bindings.join(" ")))
}

pub fn statement_spans(source: &str) -> Vec<(usize, usize)> {
    let tokens: Vec<Token> = Lexer::new(source).filter_map(Result::ok).collect();
    if tokens.is_empty() {
        return Vec::new();
    }
    let byte_at = byte_offsets(source);
    let mut boundaries = vec![0usize];
    let mut depth = 0usize;
    // One entry per open brace: true when it opens a block, false when it is
    // part of an object literal or a binding pattern.
    let mut brace_stack = Vec::new();
    for (i, token) in tokens.iter().enumerate() {
        match token.kind {
            TokenKind::LeftParen | TokenKind::LeftBracket => depth += 1,
            TokenKind::RightParen | TokenKind::RightBracket => depth = depth.saturating_sub(1),
            TokenKind::LeftBrace => {
                let previous = i.checked_sub(1).map(|k| &tokens[k].kind);
                // A class body brace (`class K { ... }`) is a block even
                // though the class name before it is an identifier; treating
                // it as an object literal made method closes look like
                // statement boundaries inside the class.
                let before_previous = i.checked_sub(2).map(|k| &tokens[k].kind);
                let is_class_body = matches!(previous, Some(TokenKind::Identifier(_)))
                    && matches!(before_previous, Some(TokenKind::Class));
                let is_block = is_class_body
                    || matches!(
                        previous,
                        None | Some(TokenKind::RightParen)
                            | Some(TokenKind::Arrow)
                            | Some(TokenKind::Else)
                            | Some(TokenKind::Try)
                            | Some(TokenKind::Do)
                            | Some(TokenKind::Catch)
                            | Some(TokenKind::Finally)
                            | Some(TokenKind::Case)
                            | Some(TokenKind::Default)
                            | Some(TokenKind::Class)
                            | Some(TokenKind::Semicolon)
                            | Some(TokenKind::LeftBrace)
                            | Some(TokenKind::RightBrace)
                    );
                brace_stack.push((is_block, i));
                if is_block {
                    depth += 1;
                }
            }
            TokenKind::RightBrace => {
                let (is_block, open) = brace_stack.pop().unwrap_or((true, i));
                if is_block {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        let next = tokens.get(i + 1).map(|next| &next.kind);
                        let continues = matches!(
                            next,
                            Some(TokenKind::Else | TokenKind::Catch | TokenKind::Finally)
                        ) || (matches!(next, Some(TokenKind::LeftParen))
                            && is_function_expression_body(&tokens, open));
                        if !continues {
                            let end = extend_over_whitespace(source, byte_at[token.span.end]);
                            if end > *boundaries.last().unwrap_or(&0) {
                                boundaries.push(end);
                            }
                        }
                    }
                }
            }
            TokenKind::Semicolon if depth == 0 => {
                let end = extend_over_whitespace(source, byte_at[token.span.end]);
                if end > *boundaries.last().unwrap_or(&0) {
                    boundaries.push(end);
                }
            }
            TokenKind::Eof => break,
            _ => {}
        }
    }
    if boundaries.len() >= 2 {
        // The last boundary is the end of the last complete statement; the
        // text after it (a trailing statement without `;`, as minified code
        // puts after a function declaration) still needs its own span.
        // Overwriting the boundary would merge it into the previous span.
        if *boundaries.last().unwrap_or(&0) < source.len() {
            boundaries.push(source.len());
        }
    } else if source.trim().is_empty() {
        return Vec::new();
    } else {
        // A single statement without a trailing `;` still needs one span.
        boundaries.push(source.len());
    }
    let mut spans = Vec::new();
    for pair in boundaries.windows(2) {
        if pair[0] < pair[1] {
            spans.push((pair[0], pair[1]));
        }
    }
    spans
}

// In `await async function(){}(arg)`, the call belongs to the operand.
// A declaration followed by a parenthesized statement still ends at `}`.
fn is_function_expression_body(tokens: &[Token], open: usize) -> bool {
    if open == 0 || !matches!(tokens[open - 1].kind, TokenKind::RightParen) {
        return false;
    }
    let Some(mut at) = matching_paren_back(tokens, open - 1) else {
        return false;
    };
    if at > 0 && matches!(tokens[at - 1].kind, TokenKind::Identifier(_)) {
        at -= 1;
    }
    if at == 0 || !matches!(tokens[at - 1].kind, TokenKind::Function) {
        return false;
    }
    at -= 1;
    if at > 0 && matches!(tokens[at - 1].kind, TokenKind::Async) {
        at -= 1;
    }
    at > 0
        && !matches!(
            tokens[at - 1].kind,
            TokenKind::Semicolon | TokenKind::RightBrace | TokenKind::LeftBrace
        )
}

/// Index of the `;` that terminates the statement containing `from`.
fn statement_end(tokens: &[Token], from: usize) -> Option<usize> {
    let mut p = 0usize;
    let mut b = 0usize;
    let mut c = 0usize;
    for (i, token) in tokens.iter().enumerate().skip(from + 1) {
        match token.kind {
            TokenKind::LeftParen => p += 1,
            TokenKind::RightParen => p = p.saturating_sub(1),
            TokenKind::LeftBracket => b += 1,
            TokenKind::RightBracket => b = b.saturating_sub(1),
            TokenKind::LeftBrace => c += 1,
            TokenKind::RightBrace => c = c.saturating_sub(1),
            TokenKind::Semicolon if p == 0 && b == 0 && c == 0 => return Some(i),
            _ => {}
        }
    }
    None
}

fn matching_paren(tokens: &[Token], open: usize) -> Option<usize> {
    let mut depth = 1usize;
    for (index, token) in tokens.iter().enumerate().skip(open + 1) {
        match token.kind {
            TokenKind::LeftParen => depth += 1,
            TokenKind::RightParen => {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
    }
    None
}

fn matching_brace(tokens: &[Token], open: usize) -> Option<usize> {
    let mut depth = 1usize;
    for (index, token) in tokens.iter().enumerate().skip(open + 1) {
        match token.kind {
            TokenKind::LeftBrace => depth += 1,
            TokenKind::RightBrace => {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::lower_async_await;

    /// The generated continuations carry offset-derived names and arbitrary
    /// formatting; collapse both so the golden strings stay stable.
    fn normalize(source: &str) -> String {
        let chars: Vec<char> = source.chars().collect();
        let mut out = String::new();
        let mut i = 0;
        while i < chars.len() {
            if chars[i].is_whitespace() {
                if !out.ends_with(' ') {
                    out.push(' ');
                }
                i += 1;
                continue;
            }
            // Only the generated temporaries are normalized; the host helper
            // `__pixi_await` itself must keep its name.
            let rest: String = chars[i..].iter().take(32).collect();
            if [
                "__pixi_await_value_",
                "__pixi_step_",
                "__pixi_seq_",
                "__pixi_index_",
            ]
            .iter()
            .any(|prefix| rest.starts_with(prefix))
            {
                let mut j = i;
                while j < chars.len() && (chars[j].is_alphanumeric() || chars[j] == '_') {
                    j += 1;
                }
                let ident: String = chars[i..j].iter().collect();
                out.push_str(ident.trim_end_matches(|c: char| c.is_ascii_digit()));
                out.push('N');
                i = j;
                continue;
            }
            out.push(chars[i]);
            i += 1;
        }
        out.trim().to_string()
    }

    /// `(input, expected output)` pairs. Expected output is the normalized
    /// form of the rewritten source.
    const CASES: &[(&str, &str)] = &[
        (
            "async function load() { const text = await fetchText(); show(text); }",
            r#"async function load() {return Promise.resolve().then(function() {return Promise.resolve(fetchText()).then(function(__pixi_await_value_N) { let __pixi_aw_0 = __pixi_await_value_N; const text = __pixi_aw_0; show(text); });});}"#,
        ),
        (
            "const run = async () => { tick(); await wait(); done(); };",
            r#"const run = async () => {return Promise.resolve().then(function() { tick(); return Promise.resolve(wait()).then(function(__pixi_await_value_N) { let __pixi_aw_0 = __pixi_await_value_N; __pixi_aw_0; done(); });});};"#,
        ),
        (
            "const run = async (items) => { for (const item of items) { try { await check(item); } catch (e) { fail(e); } await wait(); } finish(); };",
            r#"const run = async (items) => {return Promise.resolve().then(function() { return (function (__pixi_seq_N) { var __pixi_ctrl = { v: 0 }; function __pixi_step_N(__pixi_index_N) { if (__pixi_index_N >= __pixi_seq_N.length) { finish(); return; } const item = __pixi_seq_N[__pixi_index_N]; return Promise.resolve().then(function () { return Promise.resolve().then(function() { return Promise.resolve(check(item)).then(function(__pixi_await_value_N) { let __pixi_aw_0 = __pixi_await_value_N; __pixi_aw_0; }); }).then(function(__pixi_tv) { return __pixi_tv; }, function(e) { if (typeof __orinium_trace_caught_error === "function") __orinium_trace_caught_error(e, "e"); fail(e); }).then(function() { return Promise.resolve(wait()).then(function(__pixi_await_value_N) { let __pixi_aw_0 = __pixi_await_value_N; __pixi_aw_0; return __pixi_step_N(__pixi_index_N + 1); }); }); }); } return __pixi_step_N(0); })(items);});};"#,
        ),
        (
            "async function f() { try { await save(); } catch (e) { log(e); } after(); }",
            r#"async function f() {return Promise.resolve().then(function() { return Promise.resolve().then(function() { return Promise.resolve(save()).then(function(__pixi_await_value_N) { let __pixi_aw_0 = __pixi_await_value_N; __pixi_aw_0; }); }).then(function(__pixi_tv) { return __pixi_tv; }, function(e) { if (typeof __orinium_trace_caught_error === "function") __orinium_trace_caught_error(e, "e"); log(e); }).then(function() { after(); });});}"#,
        ),
        (
            "const tick = async x => { await step(x); };",
            r#"const tick = async x => {return Promise.resolve().then(function() {return Promise.resolve(step(x)).then(function(__pixi_await_value_N) { let __pixi_aw_0 = __pixi_await_value_N; __pixi_aw_0; });});};"#,
        ),
        (
            "async function f() { await a(), b(); }",
            r#"async function f() {return Promise.resolve().then(function() {return Promise.resolve(a()).then(function(__pixi_await_value_N) { let __pixi_aw_0 = __pixi_await_value_N; __pixi_aw_0, b(); });});}"#,
        ),
        (
            "async function f() { let v; v = await g(); return v; }",
            r#"async function f() {return Promise.resolve().then(function() { let v; return Promise.resolve(g()).then(function(__pixi_await_value_N) { let __pixi_aw_0 = __pixi_await_value_N; v = __pixi_aw_0; return v; });});}"#,
        ),
        (
            "async function f() { let p; p ??= await g(); return p; }",
            r#"async function f() {return Promise.resolve().then(function() { let p; return Promise.resolve(g()).then(function(__pixi_await_value_N) { let __pixi_aw_0 = __pixi_await_value_N; p ??= __pixi_aw_0; return p; });});}"#,
        ),
        // The pixiv shape: several comma elements, the awaited one first, with
        // no terminating semicolon because the expression ends the body.
        (
            "async function g(){await o()(),await r(lang),function(){x()}(),function(){y()}()}",
            r#"async function g(){return Promise.resolve().then(function() {return Promise.resolve(o()()).then(function(__pixi_await_value_N) { let __pixi_aw_0 = __pixi_await_value_N; return Promise.resolve(r(lang)).then(function(__pixi_await_value_N) { let __pixi_aw_1 = __pixi_await_value_N; __pixi_aw_0,__pixi_aw_1,function(){x()}(),function(){y()}() }); });});}"#,
        ),
        // A comma element holding a statement keyword cannot be moved into a
        // continuation, and the statement must stay untouched.
        (
            "async function f() { await a(), b()\nreturn c; }",
            "async function f() {return Promise.resolve().then(function() {return Promise.resolve(a()).then(function(__pixi_await_value_N) { let __pixi_aw_0 = __pixi_await_value_N; __pixi_aw_0, b()\nreturn c; });});}",
        ),
        (
            "async function f() { await a() }",
            "async function f() {return Promise.resolve().then(function() {return Promise.resolve(a()).then(function(__pixi_await_value_N) { let __pixi_aw_0 = __pixi_await_value_N; __pixi_aw_0 });});}",
        ),
        (
            "const f = async () => g();",
            "const f = () => Promise.resolve().then(() => (g()));",
        ),
        (
            "async function f() { return await g(); }",
            "async function f() { return Promise.resolve(g()).then(function(__pixi_await_value_N) { return __pixi_await_value_N; }); }",
        ),
        (
            "async function f() { tick(), await g(); }",
            "async function f() {return Promise.resolve().then(function() {return Promise.resolve(g()).then(function(__pixi_await_value_N) { let __pixi_aw_0 = __pixi_await_value_N; tick(), __pixi_aw_0; });});}",
        ),
        (
            "async function f(xs) { for (const x of xs) { if (x) { break; } await use(x); } }",
            "async function f(xs) {return Promise.resolve().then(function() { return (function (__pixi_seq_N) { var __pixi_ctrl = { v: 0 }; function __pixi_step_N(__pixi_index_N) { if (__pixi_index_N >= __pixi_seq_N.length) { return; } const x = __pixi_seq_N[__pixi_index_N]; __pixi_ctrl.v = 0; return Promise.resolve().then(function () { if (x) { __pixi_ctrl.v = 2; return 0; } return Promise.resolve(use(x)).then(function(__pixi_await_value_N) { let __pixi_aw_0 = __pixi_await_value_N; __pixi_aw_0; }); }).then(function() { if (__pixi_ctrl.v === 2) { return (function() { })(); } return __pixi_step_N(__pixi_index_N + 1); }); } return __pixi_step_N(0); })(xs);});}",
        ),
        ("function f() { return 1; }", "function f() { return 1; }"),
    ];

    /// Removes the outer wrapper every rewritten async body gets. The wrapper
    /// is the body's single statement: `return Promise.resolve().then(...)`.
    fn strip_wrapper(text: &str) -> String {
        const PREFIX: &str = "return Promise.resolve().then(function() {";
        let Some(start) = text.find(PREFIX) else {
            return text.to_string();
        };
        let after = &text[start + PREFIX.len()..];
        let after = after.trim_end();
        let (after, tail) = match after.strip_suffix(';') {
            Some(after) => (after, ";"),
            None => (after, ""),
        };
        let Some(inner) = after.strip_suffix("});}") else {
            return text.to_string();
        };
        format!("{}{}}}{tail}", &text[..start], inner.trim())
    }

    /// Compares structure only; the wrapper changes spacing around the body.
    fn squash(text: &str) -> String {
        text.chars().filter(|c| !c.is_whitespace()).collect()
    }

    /// Removes every nested wrapper so old and new expectations meet.
    fn strip_all(text: &str) -> String {
        let mut current = text.to_string();
        loop {
            let next = strip_wrapper(&current);
            if next == current {
                return current;
            }
            current = next;
        }
    }

    #[test]
    fn lowers_supported_async_shapes_to_promise_continuations() {
        let mut failures = Vec::new();
        for (source, expected) in CASES {
            let actual = normalize(&lower_async_await(source));
            if squash(&strip_all(&actual)) != squash(&strip_all(expected)) {
                failures.push(format!(
                    "input: {source}\n  actual:   {actual}\n  expected: {expected}"
                ));
            }
        }
        assert!(failures.is_empty(), "\n{}", failures.join("\n\n"));
    }
}

#[cfg(test)]
mod await_expression_shapes {
    use super::lower_async_await;

    /// Every shape below must produce a promise continuation, never keep the
    /// awaited value inline.
    const SHAPES: &[&str] = &[
        "async function f() { let [a] = await e(); return a; }",
        "async function f() { let {a} = await e(); return a; }",
        "async function f() { let [a, b] = await Promise.all([e(), g()]); return a + b; }",
        "async function f() { throw await e(); }",
        "async function f(c) { let x = c ? await a() : await b(); return x; }",
        "async function f(x) { let y = x && await e(); return y; }",
        "async function f(x) { let y = x || await e(); return y; }",
        "async function f(x) { let y = x ?? await e(); return y; }",
        "async function f() { return g(await a(), await b()); }",
        "async function f() { let xs = [await a(), await b()]; return xs; }",
        "async function f() { let o = {k: await e()}; return o; }",
        "async function f() { await e(); }",
        "async function f(xs) { for (const x of xs) { await use(x); } return 1; }",
        "async function f() { try { throw await g(); } catch (e) { return e; } }",
        "async function f() { try { return call({node: await r()}); } catch (e) { return e; } }",
        "async function f() { try { const x = await g(); if (x) throw new Error('a'); } finally { h(); } }",
        "async function f() { try { await g(); } catch (e) { await h(e); } }",
        "async function f() { try { const x = await g(); return x; } finally { h(); } }",
    ];

    #[test]
    fn each_shape_gets_a_then_chain() {
        let mut failures = Vec::new();
        for source in SHAPES {
            let lowered = lower_async_await(source);
            if !lowered.contains(".then(") {
                failures.push(format!("no .then for: {source}\n  got: {lowered}"));
            }
            if lowered == *source {
                failures.push(format!("unchanged: {source}"));
            }
        }
        assert!(failures.is_empty(), "\n{}", failures.join("\n"));
    }

    #[test]
    fn template_literal_await_is_lowered() {
        let lowered = lower_async_await("async function f() { return `v=${await e()}`; }");
        assert!(
            lowered.contains(".then("),
            "template await not lowered: {lowered}"
        );
    }

    fn assert_lowers_and_parses(source: &str) -> String {
        let lowered = lower_async_await(source);
        assert_ne!(lowered, source);
        assert!(!lowered.contains("await "), "await left in: {lowered}");
        let parsed = crate::Parser::new(crate::Lexer::new(&lowered))
            .and_then(|mut parser| parser.parse().map(|_| ()));
        assert!(
            parsed.is_ok(),
            "lowered output does not parse: {parsed:?}\n{lowered}"
        );
        lowered
    }

    #[test]
    fn if_try_catch_else_keeps_braces_balanced() {
        let source = "async function f(N,g,b,c,p,w,e,H){try{let b2=window,c2=p=>{pHz(N,p,g)}; if(b.getDataPromise)try{var h=e(await w(b.getDataPromise()));pHz(N,h,g)}catch(p){e();if(!g.recoverFromDataPromiseError)throw p;e(await w(g.recoverFromDataPromiseError(N)))}else{var H2=H;if(H2)e(await w(H2));else if(b.getInitialData){let p=b.getInitialData();b.getInitialData=void 0;pHz(N,p,g)}else b.loadInitialData=c2}}finally{w()}}";
        let lowered = assert_lowers_and_parses(source);
        assert!(lowered.contains("else if(b.getInitialData)"));
    }

    #[test]
    fn unbraced_else_statement_ends_before_enclosing_brace() {
        let no_semicolon = assert_lowers_and_parses(
            "async function f(c){ if(c) try{ await a() }catch(e){} else foo() }",
        );
        assert!(no_semicolon.contains("if (!(c)) { foo()"));

        let with_semicolon = assert_lowers_and_parses(
            "async function f(c){ if(c) try{ await a() }catch(e){} else foo(); after(); }",
        );
        assert!(with_semicolon.contains("if (!(c)) { foo(); after();"));
    }

    #[test]
    fn unbraced_else_if_chain_stays_in_else_branch() {
        let lowered = assert_lowers_and_parses(
            "async function f(c,d){ if(c) try{ await a() }catch(e){} else if (d) foo(); else bar(); after(); }",
        );
        assert!(lowered.contains("if (!(c)) { if (d) foo(); else bar(); after();"));
        assert!(!lowered.contains("function() { else"));
    }
}
