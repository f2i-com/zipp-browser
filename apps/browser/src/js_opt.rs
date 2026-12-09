//! Pre-compilation JS AST rewrites (via `oxc`) for `zipp-vm` compatibility.
//!
//! `zipp-vm` uses a 15-bit ordinary register space (`32,768` registers per
//! function frame) and deliberately retains staged literal blocks until the
//! enclosing statement finishes. Large real-world scripts (YouTube's
//! `ytInitialData` / `ytcfg`, Closure-compiled bundles with massive comma
//! expressions or thousands of `var` declarators, or large object/array tables)
//! can exceed 32,768 registers inside a single statement or function body.
//!
//! This module applies semantically-equivalent byte-span AST rewrites:
//! 1. Large pure-JSON object/array literals -> `JSON.parse("...")` (drops
//!    tens of thousands of registers to 2 and speeds up compilation ~50x).
//! 2. Giant `ExpressionStatement(SequenceExpression)` -> individual statements
//!    so `zipp-vm` reclaims scratch registers after every expression.
//! 3. Giant `VariableDeclaration` (`var`/`let`/`const` lists) -> individual
//!    declarations so initializer temporaries are reclaimed per declarator.
//! 4. Giant non-JSON object/array literals (containing functions/expressions,
//!    no direct `yield`/`await`) -> arrow-IIFE incremental builders, giving
//!    them an isolated frame with per-entry register reclamation.
//! 5. Three.js `StructuredUniform.setValue` lookup hoist for classic scripts.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, OnceLock};

use oxc_allocator::Allocator;
use oxc_ast::ast as ox;
use oxc_ast_visit::Visit;
use oxc_parser::Parser;
use oxc_span::{GetSpan, SourceType};

/// Cached rewrite outcome: `None` means the source required no AST rewrites,
/// avoiding pinning multi-megabyte unchanged bundles in static memory.
type CachedRewrite = Option<Arc<str>>;

fn script_cache() -> &'static Mutex<HashMap<(u64, usize), CachedRewrite>> {
    static CACHE: OnceLock<Mutex<HashMap<(u64, usize), CachedRewrite>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn aggressive_cache() -> &'static Mutex<HashMap<(u64, usize), CachedRewrite>> {
    static CACHE: OnceLock<Mutex<HashMap<(u64, usize), CachedRewrite>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn hash_source(s: &str) -> (u64, usize) {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    (h.finish(), s.len())
}

struct Edit {
    start: u32,
    end: u32,
    text: String,
}

#[derive(Clone, Copy)]
struct Config {
    json_min_bytes: u32,
    seq_min_len: usize,
    var_min_len: usize,
    obj_builder_min_props: usize,
    arr_builder_min_elems: usize,
    chunk_trigger_stmts: usize,
    chunk_max_stmts: usize,
}

const STANDARD: Config = Config {
    json_min_bytes: 4096,
    seq_min_len: 48,
    var_min_len: 48,
    obj_builder_min_props: 128,
    arr_builder_min_elems: 256,
    chunk_trigger_stmts: 3000,
    chunk_max_stmts: 500,
};

const AGGRESSIVE: Config = Config {
    json_min_bytes: 512,
    seq_min_len: 12,
    var_min_len: 12,
    obj_builder_min_props: 24,
    arr_builder_min_elems: 32,
    chunk_trigger_stmts: 600,
    chunk_max_stmts: 250,
};

fn run_pipeline(source: &str, cfg: Config) -> Option<String> {
    let (pass1, needs_chunk1, saw_large_lit1, did_split1) = run_pass(source, cfg, false, false);
    // If Pass 1 split giant `var`/comma statements without walking their children,
    // run another pass over the split output so nested large literals, `try { function }`,
    // and `.__proto__ =` inside the split statements are still rewritten.
    let (base, needs_chunk_base, saw_large_lit_base) = if did_split1 {
        let cur = pass1.as_deref().unwrap_or(source);
        let (p1b, nc1b, sl1b, _) = run_pass(cur, cfg, false, false);
        (p1b.or(pass1), needs_chunk1 || nc1b, saw_large_lit1 || sl1b)
    } else {
        (pass1, needs_chunk1, saw_large_lit1)
    };
    let structural = if saw_large_lit_base {
        let cur1 = base.as_deref().unwrap_or(source);
        let (pass2, needs_chunk2, _, _) = run_pass(cur1, cfg, true, false);
        let merged2 = pass2.or(base);
        if needs_chunk2 || needs_chunk_base {
            let cur2 = merged2.as_deref().unwrap_or(source);
            let (pass3, _, _, _) = run_pass(cur2, cfg, false, true);
            pass3.or(merged2)
        } else {
            merged2
        }
    } else if needs_chunk_base {
        let cur1 = base.as_deref().unwrap_or(source);
        let (pass2, _, _, _) = run_pass(cur1, cfg, false, true);
        pass2.or(base)
    } else {
        base
    };
    // Work around `zipp-vm` quirks in a single post-structural pass:
    // 1. `k in o` -> `__zippIn(k, o)` (avoids `keyed_memo_slot` class-version panic).
    // 2. `lhs.__proto__ = rhs` -> `__zippSetProto(lhs, rhs)` (preserves RegExp
    //    prototype-chain getters while allowing nested transforms inside lhs/rhs).
    let cur = structural.as_deref().unwrap_or(source);
    rewrite_vm_compat(cur).or(structural)
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

fn contains_in_keyword(source: &str) -> bool {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i + 2 <= len {
        if bytes[i] == b'i' && bytes[i + 1] == b'n' {
            let left_ok = i == 0 || !is_ident_byte(bytes[i - 1]);
            let right_ok = i + 2 == len || !is_ident_byte(bytes[i + 2]);
            if left_ok && right_ok {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// Find the exact 2-byte `in` operator token between `left_end` and `right_start`,
/// skipping whitespace and JS comments (`//...`, `/*...*/`).
fn find_in_token(source: &str, left_end: usize, right_start: usize) -> Option<(u32, u32)> {
    let bytes = source.as_bytes();
    let end = right_start.min(bytes.len());
    let mut i = left_end.min(end);
    while i < end {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < end {
            if bytes[i + 1] == b'/' {
                i += 2;
                while i < end && bytes[i] != b'\n' && bytes[i] != b'\r' {
                    i += 1;
                }
                continue;
            }
            if bytes[i + 1] == b'*' {
                i += 2;
                while i + 1 < end && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(end);
                continue;
            }
        }
        if i + 2 <= end && bytes[i] == b'i' && bytes[i + 1] == b'n' {
            let right_ok = i + 2 == end || !is_ident_byte(bytes[i + 2]);
            if right_ok {
                return Some((i as u32, (i + 2) as u32));
            }
        }
        // Skip any non-ASCII whitespace (e.g. NBSP / BOM) or unexpected tokens.
        i += 1;
    }
    None
}

/// Locate the `.` token immediately preceding `prop_start` (skipping whitespace and comments)
/// and the end of the `=` token immediately following `prop_end`.
fn find_proto_assign_tokens(source: &str, obj_end: usize, prop_start: usize, prop_end: usize, rhs_start: usize) -> Option<(u32, u32)> {
    let bytes = source.as_bytes();
    // Walk backwards from `prop_start` down to `obj_end` to find `.` (skipping whitespace/comments).
    let mut dot = prop_start.min(bytes.len());
    let floor = obj_end.min(dot);
    while dot > floor {
        let b = bytes[dot - 1];
        if b.is_ascii_whitespace() {
            dot -= 1;
            continue;
        }
        if dot >= floor + 2 && bytes[dot - 2] == b'*' && b == b'/' {
            // Skip block comment backwards.
            dot -= 2;
            while dot >= floor + 2 && !(bytes[dot - 2] == b'/' && bytes[dot - 1] == b'*') {
                dot -= 1;
            }
            if dot >= floor + 2 {
                dot -= 2;
                continue;
            }
            return None;
        }
        if b == b'.' {
            dot -= 1;
            break;
        }
        return None;
    }
    if bytes.get(dot) != Some(&b'.') {
        return None;
    }
    // Walk forwards from `prop_end` to `rhs_start` to find `=`.
    let limit = rhs_start.min(bytes.len());
    let mut i = prop_end.min(limit);
    while i < limit {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < limit {
            if bytes[i + 1] == b'/' {
                i += 2;
                while i < limit && bytes[i] != b'\n' && bytes[i] != b'\r' {
                    i += 1;
                }
                continue;
            }
            if bytes[i + 1] == b'*' {
                i += 2;
                while i + 1 < limit && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(limit);
                continue;
            }
        }
        if b == b'=' {
            let mut after = i + 1;
            while after < limit && bytes[after].is_ascii_whitespace() {
                after += 1;
            }
            return Some((dot as u32, after as u32));
        }
        return None;
    }
    None
}

struct VmCompatRewriteVisitor<'a> {
    source: &'a str,
    edits: Vec<Edit>,
}

impl<'a> Visit<'a> for VmCompatRewriteVisitor<'a> {
    fn visit_binary_expression(&mut self, expr: &ox::BinaryExpression<'a>) {
        let mut close_at = None;
        if expr.operator == ox::BinaryOperator::In
            && let Some((in_start, in_end)) = find_in_token(
                self.source,
                expr.left.span().end as usize,
                expr.right.span().start as usize,
            )
        {
            self.edits.push(Edit {
                start: expr.span.start,
                end: expr.span.start,
                text: " __zippIn(".to_string(),
            });
            self.edits.push(Edit {
                start: in_start,
                end: in_end,
                text: ",".to_string(),
            });
            close_at = Some(expr.span.end);
        }
        oxc_ast_visit::walk::walk_binary_expression(self, expr);
        if let Some(end) = close_at {
            self.edits.push(Edit {
                start: end,
                end,
                text: ")".to_string(),
            });
        }
    }

    fn visit_assignment_expression(&mut self, it: &ox::AssignmentExpression<'a>) {
        // Route `lhs.__proto__ = rhs` through `__zippSetProto` (skipping `super.__proto__`)
        // while still walking `lhs` and `rhs` so nested `in` / `.__proto__ =` expressions work.
        let mut close_at = None;
        if matches!(it.operator, ox::AssignmentOperator::Assign)
            && let ox::AssignmentTarget::StaticMemberExpression(mem) = &it.left
            && mem.property.name == "__proto__"
            && !matches!(mem.object, ox::Expression::Super(_))
            && let Some((dot_pos, eq_end)) = find_proto_assign_tokens(
                self.source,
                mem.object.span().end as usize,
                mem.property.span().start as usize,
                mem.property.span().end as usize,
                it.right.span().start as usize,
            )
        {
            let span = it.span();
            self.edits.push(Edit {
                start: span.start,
                end: span.start,
                text: "(__zippSetProto((".to_string(),
            });
            self.edits.push(Edit {
                start: dot_pos,
                end: eq_end,
                text: "),(".to_string(),
            });
            close_at = Some(span.end);
        }
        oxc_ast_visit::walk::walk_assignment_expression(self, it);
        if let Some(end) = close_at {
            self.edits.push(Edit {
                start: end,
                end,
                text: ")))".to_string(),
            });
        }
    }
}

fn rewrite_vm_compat(source: &str) -> Option<String> {
    if !contains_in_keyword(source) && !source.contains(".__proto__") {
        return None;
    }
    let allocator = Allocator::default();
    let ret = Parser::new(&allocator, source, SourceType::script()).parse();
    if !ret.errors.is_empty() {
        return None;
    }
    let mut visitor = VmCompatRewriteVisitor {
        source,
        edits: Vec::new(),
    };
    visitor.visit_program(&ret.program);
    if visitor.edits.is_empty() {
        return None;
    }
    // Stable sort by `(start, end)` ascending:
    // - zero-width opening edits pushed pre-order stay outer-before-inner at equal `start`
    // - zero-width closing edits pushed post-order stay inner-before-outer at equal `end`
    // - a zero-width closing edit at `p..p` runs BEFORE an adjacent operator edit at `p..p+k`
    let mut edits = visitor.edits;
    edits.sort_by(|a, b| a.start.cmp(&b.start).then_with(|| a.end.cmp(&b.end)));
    let extra: usize = edits.iter().map(|e| e.text.len()).sum();
    let mut out = String::with_capacity(source.len().saturating_add(extra));
    let mut cursor = 0usize;
    for e in edits {
        let start = e.start as usize;
        let end = e.end as usize;
        if start < cursor || end > source.len() || start > end {
            continue;
        }
        out.push_str(&source[cursor..start]);
        out.push_str(&e.text);
        cursor = end;
    }
    out.push_str(&source[cursor..]);
    Some(out)
}

fn needs_ast_pass(source: &str) -> bool {
    source.len() >= 4096
        || source.contains(".setValue(")
        || source.contains(".__proto__")
        || (source.contains("try") && source.contains("function"))
        || contains_in_keyword(source)
}

/// Prepare a classic script before handing it to `zipp-vm`.
///
/// Small scripts without `.setValue(`, `.__proto__`, or `try`+`function` skip
/// parsing completely so there is no overhead on ordinary pages.
pub(crate) fn prepare_script(source: &str) -> String {
    if !needs_ast_pass(source) {
        return source.to_string();
    }
    let key = hash_source(source);
    if let Some(hit) = script_cache().lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return match hit {
            Some(rewritten) => rewritten.to_string(),
            None => source.to_string(),
        };
    }
    let rewritten = run_pipeline(source, STANDARD);
    let mut cache = script_cache().lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() >= 512 {
        cache.clear();
    }
    match rewritten {
        Some(out) => {
            cache.insert(key, Some(Arc::from(out.as_str())));
            out
        }
        None => {
            cache.insert(key, None);
            source.to_string()
        }
    }
}

/// Owned counterpart to [`prepare_script`] that moves `source` zero-copy when
/// no AST rewrite is required.
pub(crate) fn prepare_script_owned(source: String) -> String {
    if !needs_ast_pass(&source) {
        return source;
    }
    let key = hash_source(&source);
    if let Some(hit) = script_cache().lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return match hit {
            Some(rewritten) => rewritten.to_string(),
            None => source,
        };
    }
    let rewritten = run_pipeline(&source, STANDARD);
    let mut cache = script_cache().lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() >= 512 {
        cache.clear();
    }
    match rewritten {
        Some(out) => {
            cache.insert(key, Some(Arc::from(out.as_str())));
            out
        }
        None => {
            cache.insert(key, None);
            source
        }
    }
}

/// Aggressive fallback used only when `zipp-vm` reports a 32,768-register
/// overflow on a huge minified bundle.
pub(crate) fn prepare_script_aggressive(source: &str) -> String {
    let key = hash_source(source);
    if let Some(hit) = aggressive_cache().lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return match hit {
            Some(rewritten) => rewritten.to_string(),
            None => source.to_string(),
        };
    }
    let rewritten = run_pipeline(source, AGGRESSIVE);
    let mut cache = aggressive_cache().lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() >= 128 {
        cache.clear();
    }
    match rewritten {
        Some(out) => {
            cache.insert(key, Some(Arc::from(out.as_str())));
            out
        }
        None => {
            cache.insert(key, None);
            source.to_string()
        }
    }
}

/// True when a `zipp-vm` compile error is the 32,768-register frame limit.
pub(crate) fn is_register_limit_error(err: &str) -> bool {
    err.contains("more than 32768 registers") || err.contains("too many locals, temporaries or literal elements")
}

fn run_pass(
    source: &str,
    cfg: Config,
    enable_builders: bool,
    enable_chunking: bool,
) -> (Option<String>, bool, bool, bool) {
    let allocator = Allocator::default();
    let ret = Parser::new(&allocator, source, SourceType::script()).parse();
    if !ret.errors.is_empty() {
        return (None, false, false, false);
    }

    let mut edits: Vec<Edit> = Vec::new();
    let mut visitor = OptVisitor {
        source,
        cfg,
        enable_builders,
        enable_chunking,
        in_unsafe_control_flow: 0,
        saw_large_stmt_list: false,
        saw_large_literal: false,
        did_split_stmt: false,
        edits: &mut edits,
    };
    visitor.visit_program(&ret.program);
    let needs_chunk = visitor.saw_large_stmt_list;
    let saw_large_lit = visitor.saw_large_literal;
    let did_split = visitor.did_split_stmt;

    if edits.is_empty() {
        return (None, needs_chunk, saw_large_lit, did_split);
    }
    (Some(apply_edits(source, edits)), needs_chunk, saw_large_lit, did_split)
}

fn apply_edits(source: &str, mut edits: Vec<Edit>) -> String {
    // Keep outer edits when spans overlap: sort by start ascending, end descending.
    edits.sort_by(|a, b| a.start.cmp(&b.start).then_with(|| b.end.cmp(&a.end)));
    let extra: usize = edits.iter().map(|e| e.text.len()).sum();
    let mut out = String::with_capacity(source.len().saturating_add(extra / 2));
    let mut cursor = 0usize;
    for e in edits {
        let start = e.start as usize;
        let end = e.end as usize;
        if start < cursor || end > source.len() || start > end {
            continue;
        }
        out.push_str(&source[cursor..start]);
        out.push_str(&e.text);
        cursor = end;
    }
    out.push_str(&source[cursor..]);
    out
}

struct OptVisitor<'a, 'b> {
    source: &'a str,
    cfg: Config,
    enable_builders: bool,
    enable_chunking: bool,
    /// Non-zero when inside a loop, switch, labeled statement, or `with`
    /// where chunking blocks into arrow IIFEs could disturb control flow or
    /// dynamic scope lookups.
    in_unsafe_control_flow: u32,
    saw_large_stmt_list: bool,
    saw_large_literal: bool,
    did_split_stmt: bool,
    edits: &'b mut Vec<Edit>,
}

impl<'a> OptVisitor<'a, '_> {
    fn wrap_try_block_if_fn_decl(&mut self, block: &ox::BlockStatement<'a>) {
        if !block.body.iter().any(stmt_is_fn_decl) {
            return;
        }
        let span = block.span();
        let bytes = self.source.as_bytes();
        let start = span.start as usize;
        let end = span.end as usize;
        if end >= start + 2 && bytes.get(start) == Some(&b'{') && bytes.get(end - 1) == Some(&b'}') {
            self.edits.push(Edit {
                start: span.start,
                end: span.start + 1,
                text: "{{".to_string(),
            });
            self.edits.push(Edit {
                start: span.end - 1,
                end: span.end,
                text: "}}".to_string(),
            });
        }
    }

    fn visit_statement_list(&mut self, stmts: &[ox::Statement<'a>]) {
        if self.in_unsafe_control_flow == 0 && stmts.len() >= self.cfg.chunk_trigger_stmts {
            self.saw_large_stmt_list = true;
            // When a single flat statement list (e.g. a Closure-compiled IIFE or
            // try-block with 10,000+ statements) exceeds `chunk_trigger_stmts`,
            // partition runs of chunk-safe statements into immediately-invoked
            // arrow functions `(()=>{ ... })()`. Each chunk compiles in its own
            // fresh `zipp-vm` register frame (zero accumulated locals or stained
            // `reg_kind` slots), while hoisting simple `var` names to the
            // enclosing function scope so semantics stay identical.
            if self.enable_chunking && !block_has_direct_eval_or_with(stmts) {
                self.chunk_statement_list(stmts);
                return;
            }
        }

        for stmt in stmts {
            // 1. Split giant `var a=..., b=..., ...;` declarations in statement lists.
            if let ox::Statement::VariableDeclaration(decl) = stmt
                && decl.declarations.len() >= self.cfg.var_min_len
            {
                let span = decl.span();
                let kw = decl.kind.as_str();
                let mut rebuilt = String::with_capacity((span.end - span.start) as usize + decl.declarations.len() * 6);
                for d in &decl.declarations {
                    let ds = d.span();
                    rebuilt.push_str(kw);
                    rebuilt.push(' ');
                    rebuilt.push_str(&self.source[ds.start as usize..ds.end as usize]);
                    rebuilt.push(';');
                }
                self.edits.push(Edit {
                    start: span.start,
                    end: span.end,
                    text: rebuilt,
                });
                self.did_split_stmt = true;
                continue;
            }

            // 2. Split giant comma-expression statements `e1, e2, ..., eN;`.
            if let ox::Statement::ExpressionStatement(es) = stmt
                && let ox::Expression::SequenceExpression(seq) = &es.expression
                && seq.expressions.len() >= self.cfg.seq_min_len
            {
                let span = es.span();
                let mut rebuilt = String::with_capacity((span.end - span.start) as usize + seq.expressions.len() * 4);
                for ex in &seq.expressions {
                    let es_span = ex.span();
                    let frag = self.source[es_span.start as usize..es_span.end as usize].trim();
                    if frag.starts_with('{')
                        || frag.starts_with("function")
                        || frag.starts_with("class")
                        || (frag.starts_with("async")
                            && frag
                                .get(5..)
                                .is_some_and(|r| r.starts_with(char::is_whitespace) && r.trim_start().starts_with("function")))
                        || (frag.starts_with("let")
                            && frag
                                .get(3..)
                                .is_some_and(|r| r.trim_start().starts_with('[')))
                    {
                        rebuilt.push('(');
                        rebuilt.push_str(frag);
                        rebuilt.push_str(");");
                    } else {
                        rebuilt.push_str(frag);
                        rebuilt.push(';');
                    }
                }
                self.edits.push(Edit {
                    start: span.start,
                    end: span.end,
                    text: rebuilt,
                });
                self.did_split_stmt = true;
                continue;
            }

            self.visit_statement(stmt);
        }
    }

    fn chunk_statement_list(&mut self, stmts: &[ox::Statement<'a>]) {
        use std::collections::HashSet;

        struct ChunkItem<'s> {
            start: u32,
            end: u32,
            code: String,
            hoisted: Vec<&'s str>,
        }

        let flush_chunk = |items: &mut Vec<ChunkItem<'_>>, edits: &mut Vec<Edit>| {
            if items.len() < 16 {
                items.clear();
                return;
            }
            let first_start = items.first().unwrap().start;
            let last_end = items.last().unwrap().end;
            let mut seen: HashSet<&str> = HashSet::new();
            let mut vars: Vec<&str> = Vec::new();
            let mut body_bytes = 0usize;
            for item in items.iter() {
                body_bytes += item.code.len() + 1;
                for &v in &item.hoisted {
                    if seen.insert(v) {
                        vars.push(v);
                    }
                }
            }
            let mut out = String::with_capacity(body_bytes + vars.len() * 8 + 32);
            if !vars.is_empty() {
                out.push_str("var ");
                for (i, v) in vars.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(v);
                }
                out.push(';');
            }
            out.push_str("(()=>{");
            for item in items.iter() {
                out.push_str(&item.code);
                if !item.code.ends_with(';') && !item.code.ends_with('}') {
                    out.push(';');
                }
                out.push('\n');
            }
            out.push_str("})();");
            edits.push(Edit {
                start: first_start,
                end: last_end,
                text: out,
            });
            items.clear();
        };

        let mut chunk: Vec<ChunkItem<'a>> = Vec::with_capacity(self.cfg.chunk_max_stmts);
        for stmt in stmts {
            match prepare_chunk_item(stmt, self.source) {
                Some((code, hoisted)) => {
                    let sp = stmt.span();
                    chunk.push(ChunkItem {
                        start: sp.start,
                        end: sp.end,
                        code,
                        hoisted,
                    });
                    if chunk.len() >= self.cfg.chunk_max_stmts {
                        flush_chunk(&mut chunk, self.edits);
                    }
                }
                None => {
                    flush_chunk(&mut chunk, self.edits);
                    self.visit_statement(stmt);
                }
            }
        }
        flush_chunk(&mut chunk, self.edits);
    }
}

impl<'a> Visit<'a> for OptVisitor<'a, '_> {
    fn visit_program(&mut self, it: &ox::Program<'a>) {
        self.visit_statement_list(&it.body);
    }

    fn visit_block_statement(&mut self, it: &ox::BlockStatement<'a>) {
        self.visit_statement_list(&it.body);
    }

    fn visit_function_body(&mut self, it: &ox::FunctionBody<'a>) {
        let saved = self.in_unsafe_control_flow;
        self.in_unsafe_control_flow = 0;
        self.visit_statement_list(&it.statements);
        self.in_unsafe_control_flow = saved;
    }

    fn visit_for_statement(&mut self, it: &ox::ForStatement<'a>) {
        self.in_unsafe_control_flow += 1;
        oxc_ast_visit::walk::walk_for_statement(self, it);
        self.in_unsafe_control_flow -= 1;
    }

    fn visit_for_in_statement(&mut self, it: &ox::ForInStatement<'a>) {
        self.in_unsafe_control_flow += 1;
        oxc_ast_visit::walk::walk_for_in_statement(self, it);
        self.in_unsafe_control_flow -= 1;
    }

    fn visit_for_of_statement(&mut self, it: &ox::ForOfStatement<'a>) {
        self.in_unsafe_control_flow += 1;
        oxc_ast_visit::walk::walk_for_of_statement(self, it);
        self.in_unsafe_control_flow -= 1;
    }

    fn visit_while_statement(&mut self, it: &ox::WhileStatement<'a>) {
        self.in_unsafe_control_flow += 1;
        oxc_ast_visit::walk::walk_while_statement(self, it);
        self.in_unsafe_control_flow -= 1;
    }

    fn visit_do_while_statement(&mut self, it: &ox::DoWhileStatement<'a>) {
        self.in_unsafe_control_flow += 1;
        oxc_ast_visit::walk::walk_do_while_statement(self, it);
        self.in_unsafe_control_flow -= 1;
    }

    fn visit_switch_statement(&mut self, it: &ox::SwitchStatement<'a>) {
        self.in_unsafe_control_flow += 1;
        oxc_ast_visit::walk::walk_switch_statement(self, it);
        self.in_unsafe_control_flow -= 1;
    }

    fn visit_labeled_statement(&mut self, it: &ox::LabeledStatement<'a>) {
        self.in_unsafe_control_flow += 1;
        oxc_ast_visit::walk::walk_labeled_statement(self, it);
        self.in_unsafe_control_flow -= 1;
    }

    fn visit_with_statement(&mut self, it: &ox::WithStatement<'a>) {
        self.in_unsafe_control_flow += 1;
        oxc_ast_visit::walk::walk_with_statement(self, it);
        self.in_unsafe_control_flow -= 1;
    }

    fn visit_try_statement(&mut self, it: &ox::TryStatement<'a>) {
        // `zipp-vm v0.0.44` compiles `try`/`catch`/`finally` bodies directly
        // without running BlockDeclarationInstantiation's function-declaration
        // hoisting pre-pass, so `async function`, `function*`, and strict-mode
        // `function` declarations directly inside `try`/`catch`/`finally` fail
        // with `ReferenceError: <name> is not defined` (e.g. YouTube's `u$r`).
        // Wrapping such bodies in an inner block (`try {{ ... }}`) routes them
        // through `Stmt::Block`, which runs full BlockDeclarationInstantiation
        // while preserving exact lexical scope, hoisting, and completion value.
        self.wrap_try_block_if_fn_decl(&it.block);
        if let Some(handler) = &it.handler {
            self.wrap_try_block_if_fn_decl(&handler.body);
        }
        if let Some(finalizer) = &it.finalizer {
            self.wrap_try_block_if_fn_decl(finalizer);
        }
        oxc_ast_visit::walk::walk_try_statement(self, it);
    }

    fn visit_expression_statement(&mut self, it: &ox::ExpressionStatement<'a>) {
        // Hoist Three.js `StructuredUniform.setValue`: `u.setValue(gl, value[u.id], textures)`.
        if let ox::Expression::CallExpression(call) = &it.expression
            && call.arguments.len() == 3
            && let ox::Expression::StaticMemberExpression(callee) = &call.callee
            && callee.property.name == "setValue"
            && let ox::Expression::Identifier(recv) = &callee.object
            && let ox::Argument::ComputedMemberExpression(arg1) = &call.arguments[1]
            && let ox::Expression::StaticMemberExpression(idx_mem) = &arg1.expression
            && idx_mem.property.name == "id"
            && let ox::Expression::Identifier(idx_obj) = &idx_mem.object
            && idx_obj.name == recv.name
        {
            let stmt_span = it.span();
            let rs = recv.span();
            let a0 = call.arguments[0].span();
            let a1 = call.arguments[1].span();
            let a2 = call.arguments[2].span();
            let r_txt = &self.source[rs.start as usize..rs.end as usize];
            let a0_txt = &self.source[a0.start as usize..a0.end as usize];
            let a1_txt = &self.source[a1.start as usize..a1.end as usize];
            let a2_txt = &self.source[a2.start as usize..a2.end as usize];
            self.edits.push(Edit {
                start: stmt_span.start,
                end: stmt_span.end,
                text: format!("{{let __zv={a1_txt};{r_txt}.setValue({a0_txt},__zv,{a2_txt});}}"),
            });
            return;
        }
        oxc_ast_visit::walk::walk_expression_statement(self, it);
    }

    fn visit_object_expression(&mut self, it: &ox::ObjectExpression<'a>) {
        let span = it.span();
        let byte_len = span.end - span.start;
        if byte_len >= self.cfg.json_min_bytes {
            let mut json = String::with_capacity(byte_len as usize);
            if write_json_object(it, &mut json) {
                self.edits.push(Edit {
                    start: span.start,
                    end: span.end,
                    text: wrap_json_parse(&json),
                });
                return;
            }
        }
        if it.properties.len() >= self.cfg.obj_builder_min_props {
            self.saw_large_literal = true;
            if self.enable_builders
                && let Some(builder) = build_object_iife(it, self.source)
            {
                self.edits.push(Edit {
                    start: span.start,
                    end: span.end,
                    text: builder,
                });
                return;
            }
        }
        oxc_ast_visit::walk::walk_object_expression(self, it);
    }

    fn visit_array_expression(&mut self, it: &ox::ArrayExpression<'a>) {
        let span = it.span();
        let byte_len = span.end - span.start;
        if byte_len >= self.cfg.json_min_bytes {
            let mut json = String::with_capacity(byte_len as usize);
            if write_json_array(it, &mut json) {
                self.edits.push(Edit {
                    start: span.start,
                    end: span.end,
                    text: wrap_json_parse(&json),
                });
                return;
            }
        }
        if it.elements.len() >= self.cfg.arr_builder_min_elems {
            self.saw_large_literal = true;
            if self.enable_builders
                && let Some(builder) = build_array_iife(it, self.source)
            {
                self.edits.push(Edit {
                    start: span.start,
                    end: span.end,
                    text: builder,
                });
                return;
            }
        }
        oxc_ast_visit::walk::walk_array_expression(self, it);
    }
}

fn stmt_is_fn_decl(stmt: &ox::Statement<'_>) -> bool {
    match stmt {
        ox::Statement::FunctionDeclaration(_) => true,
        ox::Statement::LabeledStatement(lab) => stmt_is_fn_decl(&lab.body),
        _ => false,
    }
}

/// Emit `JSON.parse("...")` with safe JS string escaping (including U+2028/U+2029),
/// bulk-copying unescaped spans to avoid per-character UTF-8 push overhead.
fn wrap_json_parse(json: &str) -> String {
    let mut out = String::with_capacity(json.len() + 24);
    out.push_str("JSON.parse(\"");
    let mut last = 0usize;
    for (idx, ch) in json.char_indices() {
        let esc = match ch {
            '\\' => "\\\\",
            '"' => "\\\"",
            '\n' => "\\n",
            '\r' => "\\r",
            '\u{2028}' => "\\u2028",
            '\u{2029}' => "\\u2029",
            _ => continue,
        };
        if idx > last {
            out.push_str(&json[last..idx]);
        }
        out.push_str(esc);
        last = idx + ch.len_utf8();
    }
    if last < json.len() {
        out.push_str(&json[last..]);
    }
    out.push_str("\")");
    out
}

fn push_json_string(s: &str, out: &mut String) {
    use std::fmt::Write as _;
    out.push('"');
    let mut last = 0usize;
    for (idx, ch) in s.char_indices() {
        let code = ch as u32;
        if ch == '"' || ch == '\\' || code < 0x20 {
            if idx > last {
                out.push_str(&s[last..idx]);
            }
            match ch {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\x08' => out.push_str("\\b"),
                '\x0c' => out.push_str("\\f"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                _ => {
                    let _ = write!(out, "\\u{code:04x}");
                }
            }
            last = idx + ch.len_utf8();
        }
    }
    if last < s.len() {
        out.push_str(&s[last..]);
    }
    out.push('"');
}

fn write_json_expr(expr: &ox::Expression<'_>, out: &mut String) -> bool {
    use std::fmt::Write as _;
    match expr {
        ox::Expression::NullLiteral(_) => {
            out.push_str("null");
            true
        }
        ox::Expression::BooleanLiteral(b) => {
            out.push_str(if b.value { "true" } else { "false" });
            true
        }
        ox::Expression::StringLiteral(s) => {
            if s.lone_surrogates {
                return false;
            }
            push_json_string(s.value.as_str(), out);
            true
        }
        ox::Expression::NumericLiteral(n) => {
            if !n.value.is_finite() || (n.value == 0.0 && n.value.is_sign_negative()) {
                return false;
            }
            if let Some(num) = serde_json::Number::from_f64(n.value) {
                let _ = write!(out, "{num}");
                true
            } else {
                false
            }
        }
        ox::Expression::UnaryExpression(u) => {
            if u.operator == ox::UnaryOperator::UnaryNegation
                && let ox::Expression::NumericLiteral(n) = &u.argument
                && n.value.is_finite()
                && n.value != 0.0
                && let Some(num) = serde_json::Number::from_f64(-n.value)
            {
                let _ = write!(out, "{num}");
                return true;
            }
            false
        }
        ox::Expression::ArrayExpression(arr) => write_json_array(arr, out),
        ox::Expression::ObjectExpression(obj) => write_json_object(obj, out),
        _ => false,
    }
}

fn write_json_array(arr: &ox::ArrayExpression<'_>, out: &mut String) -> bool {
    out.push('[');
    for (idx, elem) in arr.elements.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        let Some(expr) = elem.as_expression() else {
            return false;
        };
        if !write_json_expr(expr, out) {
            return false;
        }
    }
    out.push(']');
    true
}

fn write_json_object(obj: &ox::ObjectExpression<'_>, out: &mut String) -> bool {
    out.push('{');
    for (idx, prop_kind) in obj.properties.iter().enumerate() {
        let ox::ObjectPropertyKind::ObjectProperty(prop) = prop_kind else {
            return false;
        };
        if prop.kind != ox::PropertyKind::Init || prop.method || prop.computed {
            return false;
        }
        let key_owned: String;
        let key: &str = match &prop.key {
            ox::PropertyKey::StaticIdentifier(id) => id.name.as_str(),
            ox::PropertyKey::StringLiteral(s) => {
                if s.lone_surrogates {
                    return false;
                }
                s.value.as_str()
            }
            ox::PropertyKey::NumericLiteral(n) if n.value.is_finite() => {
                let v = n.value;
                if v == 0.0 {
                    key_owned = "0".to_string();
                } else if v.fract() == 0.0 && v > 0.0 && v <= 9_007_199_254_740_991.0 {
                    key_owned = format!("{}", v as u64);
                } else {
                    let abs = v.abs();
                    if !(1e-6..1e21).contains(&abs) {
                        return false;
                    }
                    key_owned = v.to_string();
                }
                &key_owned
            }
            _ => return false,
        };
        if key == "__proto__" {
            return false;
        }
        if idx > 0 {
            out.push(',');
        }
        push_json_string(key, out);
        out.push(':');
        if !write_json_expr(&prop.value, out) {
            return false;
        }
    }
    out.push('}');
    true
}

/// Checks whether an expression contains a direct `yield` or `await` outside
/// nested functions (the only constructs that cannot cross a non-async arrow
/// boundary; `this`, `arguments`, `super`, `new.target` are lexically inherited).
#[derive(Default)]
struct DirectSuspendScan {
    depth: u32,
    has_suspend: bool,
}

impl<'a> Visit<'a> for DirectSuspendScan {
    fn visit_function_body(&mut self, it: &ox::FunctionBody<'a>) {
        self.depth += 1;
        oxc_ast_visit::walk::walk_function_body(self, it);
        self.depth -= 1;
    }

    fn visit_await_expression(&mut self, it: &ox::AwaitExpression<'a>) {
        if self.depth == 0 {
            self.has_suspend = true;
            return;
        }
        oxc_ast_visit::walk::walk_await_expression(self, it);
    }

    fn visit_yield_expression(&mut self, it: &ox::YieldExpression<'a>) {
        if self.depth == 0 {
            self.has_suspend = true;
            return;
        }
        oxc_ast_visit::walk::walk_yield_expression(self, it);
    }
}

/// Checks whether a statement list contains direct `eval(...)` or `with (...)`
/// (outside nested functions), where introducing an arrow IIFE boundary could
/// change dynamic scope resolution.
fn block_has_direct_eval_or_with<'a>(stmts: &[ox::Statement<'a>]) -> bool {
    #[derive(Default)]
    struct EvalWithScan {
        fn_depth: u32,
        found: bool,
    }
    impl<'a> Visit<'a> for EvalWithScan {
        fn visit_function_body(&mut self, it: &ox::FunctionBody<'a>) {
            self.fn_depth += 1;
            oxc_ast_visit::walk::walk_function_body(self, it);
            self.fn_depth -= 1;
        }
        fn visit_with_statement(&mut self, _it: &ox::WithStatement<'a>) {
            if self.fn_depth == 0 {
                self.found = true;
            }
        }
        fn visit_call_expression(&mut self, it: &ox::CallExpression<'a>) {
            if self.fn_depth == 0
                && let ox::Expression::Identifier(id) = &it.callee
                && id.name == "eval"
            {
                self.found = true;
                return;
            }
            oxc_ast_visit::walk::walk_call_expression(self, it);
        }
    }
    let mut scan = EvalWithScan::default();
    for s in stmts {
        scan.visit_statement(s);
        if scan.found {
            return true;
        }
    }
    false
}

/// Inspects a single statement to decide whether it can safely execute inside
/// a chunk arrow IIFE `(()=>{ ... })()`, returning `(chunk_code, hoisted_vars)`.
fn prepare_chunk_item<'a>(stmt: &ox::Statement<'a>, source: &'a str) -> Option<(String, Vec<&'a str>)> {
    // Declarations that are block-scoped or hoisted as functions stay outside chunks.
    match stmt {
        ox::Statement::FunctionDeclaration(_)
        | ox::Statement::ClassDeclaration(_)
        | ox::Statement::ImportDeclaration(_)
        | ox::Statement::ExportAllDeclaration(_)
        | ox::Statement::ExportDefaultDeclaration(_)
        | ox::Statement::ExportNamedDeclaration(_) => return None,
        ox::Statement::VariableDeclaration(decl) => {
            if decl.kind != ox::VariableDeclarationKind::Var {
                return None;
            }
            let mut hoisted: Vec<&'a str> = Vec::with_capacity(decl.declarations.len());
            let mut code = String::new();
            for d in &decl.declarations {
                let ox::BindingPattern::BindingIdentifier(id) = &d.id else {
                    return None;
                };
                let name = id.name.as_str();
                if name == "eval" || name == "arguments" {
                    return None;
                }
                hoisted.push(name);
                if let Some(init) = &d.init {
                    let mut scan = DirectSuspendScan::default();
                    scan.visit_expression(init);
                    if scan.has_suspend {
                        return None;
                    }
                    let is = init.span();
                    let init_src = source[is.start as usize..is.end as usize].trim();
                    code.push_str(name);
                    code.push('=');
                    // Preserve NamedEvaluation for `var C = class ...` / `var f = function ...`.
                    if matches!(
                        init,
                        ox::Expression::FunctionExpression(_)
                            | ox::Expression::ArrowFunctionExpression(_)
                            | ox::Expression::ClassExpression(_)
                    ) {
                        code.push_str(init_src);
                    } else {
                        code.push('(');
                        code.push_str(init_src);
                        code.push(')');
                    }
                    code.push(';');
                }
            }
            return Some((code, hoisted));
        }
        _ => {}
    }

    // Any other statement: safe verbatim iff it contains no direct return,
    // yield, await, var/function declaration, eval, with, or escaping
    // break/continue outside nested functions.
    #[derive(Default)]
    struct StmtChunkScan {
        fn_depth: u32,
        loop_depth: u32,
        switch_depth: u32,
        unsafe_stmt: bool,
    }
    impl<'a> Visit<'a> for StmtChunkScan {
        fn visit_function_body(&mut self, it: &ox::FunctionBody<'a>) {
            self.fn_depth += 1;
            oxc_ast_visit::walk::walk_function_body(self, it);
            self.fn_depth -= 1;
        }
        fn visit_return_statement(&mut self, _it: &ox::ReturnStatement<'a>) {
            if self.fn_depth == 0 {
                self.unsafe_stmt = true;
            }
        }
        fn visit_yield_expression(&mut self, _it: &ox::YieldExpression<'a>) {
            if self.fn_depth == 0 {
                self.unsafe_stmt = true;
            }
        }
        fn visit_await_expression(&mut self, _it: &ox::AwaitExpression<'a>) {
            if self.fn_depth == 0 {
                self.unsafe_stmt = true;
            }
        }
        fn visit_with_statement(&mut self, _it: &ox::WithStatement<'a>) {
            if self.fn_depth == 0 {
                self.unsafe_stmt = true;
            }
        }
        fn visit_statement(&mut self, it: &ox::Statement<'a>) {
            if self.fn_depth == 0 && matches!(it, ox::Statement::FunctionDeclaration(_)) {
                self.unsafe_stmt = true;
                return;
            }
            oxc_ast_visit::walk::walk_statement(self, it);
        }
        fn visit_variable_declaration(&mut self, it: &ox::VariableDeclaration<'a>) {
            if self.fn_depth == 0 && it.kind == ox::VariableDeclarationKind::Var {
                self.unsafe_stmt = true;
                return;
            }
            oxc_ast_visit::walk::walk_variable_declaration(self, it);
        }
        fn visit_break_statement(&mut self, it: &ox::BreakStatement<'a>) {
            if self.fn_depth == 0 && (it.label.is_some() || (self.loop_depth == 0 && self.switch_depth == 0)) {
                self.unsafe_stmt = true;
            }
        }
        fn visit_continue_statement(&mut self, it: &ox::ContinueStatement<'a>) {
            if self.fn_depth == 0 && (it.label.is_some() || self.loop_depth == 0) {
                self.unsafe_stmt = true;
            }
        }
        fn visit_for_statement(&mut self, it: &ox::ForStatement<'a>) {
            self.loop_depth += 1;
            oxc_ast_visit::walk::walk_for_statement(self, it);
            self.loop_depth -= 1;
        }
        fn visit_for_in_statement(&mut self, it: &ox::ForInStatement<'a>) {
            self.loop_depth += 1;
            oxc_ast_visit::walk::walk_for_in_statement(self, it);
            self.loop_depth -= 1;
        }
        fn visit_for_of_statement(&mut self, it: &ox::ForOfStatement<'a>) {
            if it.r#await {
                self.unsafe_stmt = true;
            }
            self.loop_depth += 1;
            oxc_ast_visit::walk::walk_for_of_statement(self, it);
            self.loop_depth -= 1;
        }
        fn visit_while_statement(&mut self, it: &ox::WhileStatement<'a>) {
            self.loop_depth += 1;
            oxc_ast_visit::walk::walk_while_statement(self, it);
            self.loop_depth -= 1;
        }
        fn visit_do_while_statement(&mut self, it: &ox::DoWhileStatement<'a>) {
            self.loop_depth += 1;
            oxc_ast_visit::walk::walk_do_while_statement(self, it);
            self.loop_depth -= 1;
        }
        fn visit_switch_statement(&mut self, it: &ox::SwitchStatement<'a>) {
            self.switch_depth += 1;
            oxc_ast_visit::walk::walk_switch_statement(self, it);
            self.switch_depth -= 1;
        }
    }

    let mut scan = StmtChunkScan::default();
    scan.visit_statement(stmt);
    if scan.unsafe_stmt {
        return None;
    }
    let sp = stmt.span();
    Some((source[sp.start as usize..sp.end as usize].to_string(), Vec::new()))
}

fn build_object_iife(obj: &ox::ObjectExpression<'_>, source: &str) -> Option<String> {
    let mut scan = DirectSuspendScan::default();
    scan.visit_object_expression(obj);
    if scan.has_suspend {
        return None;
    }
    let span = obj.span();
    let mut out = String::with_capacity((span.end - span.start) as usize + obj.properties.len() * 12 + 32);
    out.push_str("(()=>{var __zo={};");
    for prop_kind in &obj.properties {
        match prop_kind {
            ox::ObjectPropertyKind::ObjectProperty(prop) => {
                if prop.kind != ox::PropertyKind::Init || prop.method {
                    return None;
                }
                let val_span = prop.value.span();
                let val_src = &source[val_span.start as usize..val_span.end as usize];
                let needs_parens = matches!(prop.value, ox::Expression::SequenceExpression(_));
                if prop.computed {
                    let ks = prop.key.span();
                    let key_src = &source[ks.start as usize..ks.end as usize];
                    let key_needs_parens = matches!(
                        prop.key,
                        ox::PropertyKey::SequenceExpression(_)
                    );
                    // Use Object.defineProperty so computed key "__proto__" defines an own property
                    // rather than mutating the prototype chain.
                    out.push_str("Object.defineProperty(__zo,");
                    if key_needs_parens {
                        out.push('(');
                        out.push_str(key_src);
                        out.push(')');
                    } else {
                        out.push_str(key_src);
                    }
                    out.push_str(",{value:");
                    if needs_parens {
                        out.push('(');
                        out.push_str(val_src);
                        out.push(')');
                    } else {
                        out.push_str(val_src);
                    }
                    out.push_str(",writable:true,enumerable:true,configurable:true});");
                } else {
                    let key_owned: String;
                    let key: &str = match &prop.key {
                        ox::PropertyKey::StaticIdentifier(id) => id.name.as_str(),
                        ox::PropertyKey::StringLiteral(s) => {
                            if s.lone_surrogates {
                                return None;
                            }
                            s.value.as_str()
                        }
                        ox::PropertyKey::NumericLiteral(n) if n.value.is_finite() => {
                            if n.value.fract() == 0.0
                                && n.value >= 0.0
                                && n.value <= 9_007_199_254_740_991.0
                            {
                                key_owned = format!("{}", n.value as u64);
                                &key_owned
                            } else if n.value.abs() < 1e21 && (n.value == 0.0 || n.value.abs() >= 1e-6) {
                                key_owned = n.value.to_string();
                                &key_owned
                            } else {
                                return None;
                            }
                        }
                        _ => return None,
                    };
                    if key == "__proto__" {
                        return None;
                    }
                    out.push_str("__zo[");
                    push_json_string(key, &mut out);
                    if needs_parens {
                        out.push_str("]=(");
                        out.push_str(val_src);
                        out.push_str(");");
                    } else {
                        out.push_str("]=");
                        out.push_str(val_src);
                        out.push(';');
                    }
                }
            }
            ox::ObjectPropertyKind::SpreadProperty(sp) => {
                let s = sp.argument.span();
                let arg_src = &source[s.start as usize..s.end as usize];
                out.push_str("Object.assign(__zo,");
                if matches!(sp.argument, ox::Expression::SequenceExpression(_)) {
                    out.push('(');
                    out.push_str(arg_src);
                    out.push(')');
                } else {
                    out.push_str(arg_src);
                }
                out.push_str(");");
            }
        }
    }
    out.push_str("return __zo;})()");
    Some(out)
}

fn build_array_iife(arr: &ox::ArrayExpression<'_>, source: &str) -> Option<String> {
    let mut scan = DirectSuspendScan::default();
    scan.visit_array_expression(arr);
    if scan.has_suspend {
        return None;
    }
    let span = arr.span();
    let mut out = String::with_capacity((span.end - span.start) as usize + arr.elements.len() * 10 + 32);
    out.push_str("(()=>{var __za=[];");
    for elem in &arr.elements {
        match elem {
            ox::ArrayExpressionElement::Elision(_) => return None,
            ox::ArrayExpressionElement::SpreadElement(sp) => {
                let s = sp.argument.span();
                out.push_str("for(var __zs of (");
                out.push_str(&source[s.start as usize..s.end as usize]);
                out.push_str("))__za.push(__zs);");
            }
            other => {
                let expr = other.as_expression()?;
                let s = expr.span();
                // Always parenthesize elements because oxc strips outer parens from
                // SequenceExpressions like `(0, _mod.fn)()` — without parens,
                // `__za.push(0, _mod.fn())` would push TWO elements instead of one!
                out.push_str("__za.push((");
                out.push_str(&source[s.start as usize..s.end as usize]);
                out.push_str("));");
            }
        }
    }
    out.push_str("return __za;})()");
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zipp_vm::embed::{JsValue, compile_script};

    #[test]
    fn rewrites_huge_json_object_literal_to_json_parse() {
        let mut src = String::from("var ytInitialData = { contents: [");
        for i in 0..60 {
            if i > 0 {
                src.push(',');
            }
            src.push_str(&format!(r##"{{ id: "vid_{i}", title: "Video \"#{i}\"", blocks: ["##));
            for j in 0..20 {
                if j > 0 {
                    src.push(',');
                }
                src.push_str(&format!(
                    r##"{{ a: {j}, b: "t{j}", c: true, d: null, e: [1, 2, 3, 4], f: {{ x: {i}, y: {j}, z: "ok" }} }}"##
                ));
            }
            src.push_str("] }");
        }
        src.push_str("] };");

        let prepared = prepare_script(&src);
        assert!(prepared.contains("JSON.parse("), "expected JSON.parse rewrite");
        let mut state = compile_script("").expect("empty realm compiles");
        state.run_init().unwrap();
        state.run_script(&prepared).expect("prepared script executes cleanly");
        let res = state.run_script("ytInitialData.contents.length").unwrap();
        assert_eq!(res, JsValue::Number(60.0));
        let title = state.run_script("ytInitialData.contents[5].title").unwrap();
        assert_eq!(title, JsValue::String("Video \"#5\"".into()));
    }

    #[test]
    fn chunks_giant_statement_list_past_32768_register_limit() {
        // Reproduce zipp-vm's 32768-register overflow on Closure-style IIFEs:
        // a single function whose try-block has thousands of statements with
        // alternating numeric/boolean argument calls and hoisted `var` bindings
        // stains `reg_kind` slots across statements until `alloc_block` crosses
        // 32768 registers.
        let mut src = String::from(
            "var out = {};\n\
             (function(_) {\n\
               var selfRef = this;\n\
               try {\n\
                 var sum = 0;\n\
                 function sink(a, b, c, d) { sum += (a ? 1 : 0) + (b ? 1 : 0); }\n",
        );
        // 6,000 alternating boolean/numeric call statements plus `var` bindings
        // and a NamedEvaluation class expression inside the try block.
        src.push_str("var C0 = class { static tag() { return 7; } };\n");
        for i in 0..4000 {
            if i % 2 == 0 {
                src.push_str(&format!("var v{i} = {i}; sink(1, !0, {i}, !1);\n"));
            } else {
                src.push_str(&format!("sink(!0, {i}, !1, 2);\n"));
            }
        }
        src.push_str(
            "_.sum = sum;\n\
             _.last = v3998;\n\
             _.clsName = C0.name;\n\
             _.clsTag = C0.tag();\n\
             _.sameThis = (selfRef === this);\n\
             try { throw new Error('boom'); } catch (inner) { _.caughtInner = inner.message; }\n\
           } catch (e) { _.caughtOuter = String(e); }\n\
         }).call(out, out);",
        );

        let prepared = prepare_script_aggressive(&src);
        assert!(prepared.contains("(()=>{"), "expected arrow-IIFE statement chunking");
        let mut state = compile_script("").expect("empty realm compiles");
        state.run_init().unwrap();
        state
            .run_script(&prepared)
            .expect("chunked bundle compiles and executes cleanly");
        assert_eq!(state.run_script("out.sum").unwrap(), JsValue::Number(8000.0));
        assert_eq!(state.run_script("out.last").unwrap(), JsValue::Number(3998.0));
        assert_eq!(state.run_script("out.clsName").unwrap(), JsValue::String("C0".into()));
        assert_eq!(state.run_script("out.clsTag").unwrap(), JsValue::Number(7.0));
        assert_eq!(state.run_script("out.sameThis").unwrap(), JsValue::Bool(true));
        assert_eq!(
            state.run_script("out.caughtInner").unwrap(),
            JsValue::String("boom".into())
        );
    }

    #[test]
    fn splits_huge_comma_sequence_and_non_json_object_table() {
        let mut seq = String::from("var acc = 0;\n");
        for i in 0..2000 {
            if i > 0 {
                seq.push(',');
            }
            seq.push_str("(acc += 1)");
        }
        seq.push_str(";\nvar tbl = {");
        for i in 0..200 {
            if i > 0 {
                seq.push(',');
            }
            seq.push_str(&format!("k{i}: function() {{ return {i}; }}"));
        }
        seq.push_str("};\nacc + tbl.k199();");

        let prepared = prepare_script_aggressive(&seq);
        assert!(prepared.contains("var __zo={};"));
        let mut state = compile_script("").expect("empty realm compiles");
        state.run_init().unwrap();
        let res = state.run_script(&prepared).expect("prepared bundle runs");
        assert_eq!(res, JsValue::Number(2199.0));
    }

    #[test]
    fn preserves_proto_and_key_order_without_misrewriting() {
        let src = format!(
            "var o = {{ __proto__: null, pad: \"{}\" }}; Object.getPrototypeOf(o) === null;",
            "x".repeat(5000)
        );
        let prepared = prepare_script(&src);
        assert!(!prepared.contains("JSON.parse("), "must not rewrite __proto__ object");
        let mut state = compile_script("").expect("empty realm compiles");
        state.run_init().unwrap();
        assert_eq!(state.run_script(&prepared).unwrap(), JsValue::Bool(true));
    }

    #[test]
    fn rewrites_dunder_proto_assignment_without_touching_object_literals() {
        let src = "var p = RegExp(); var r = /abc/g; r.__proto__ = p; var o = { __proto__: p };";
        let prepared = prepare_script(src);
        assert!(prepared.contains("__zippSetProto((r),(p))"), "got: {prepared}");
        assert!(prepared.contains("{ __proto__: p }"), "object literal must stay intact: {prepared}");
    }

    #[test]
    fn wraps_try_catch_finally_function_declarations_for_zipp_vm() {
        let src = r#"
            "use strict";
            var out = [];
            try {
                out.push(hoisted());
                function hoisted() { return 1; }
                function* gen() { yield 2; }
                out.push(gen().next().value);
                throw new Error("x");
            } catch (e) {
                function* cgen() { yield 3; }
                out.push(cgen().next().value);
            } finally {
                function* fgen() { yield 4; }
                out.push(fgen().next().value);
            }
            async function runAsync() {
                try {
                    var v = await C();
                    async function C() { return 42; }
                    return v;
                } finally {}
            }
            var asyncOk = 0;
            var asyncErr = "";
            runAsync().then(function(v) { asyncOk = v; }, function(e) { asyncErr = String(e); });
            var syncOut = out.join(",");
        "#;
        let prepared = prepare_script(src);
        assert!(prepared.contains("try {{"), "got: {prepared}");
        assert!(prepared.contains("catch (e) {{"), "got: {prepared}");
        assert!(prepared.contains("finally {{"), "got: {prepared}");
        let mut state = compile_script(&prepared).expect("prepared try/fn script compiles");
        state.run_init().unwrap();
        let res = state.run_script("syncOut").expect("syncOut readable");
        assert_eq!(res, JsValue::String("1,2,3,4".to_string()));
        let err = state.run_script("asyncErr").expect("asyncErr readable");
        assert_eq!(err, JsValue::String(String::new()));
        let ares = state.run_script("asyncOk").expect("asyncOk readable");
        assert_eq!(ares, JsValue::Number(42.0));
    }

    #[test]
    fn round3_array_sequence_parens_and_nested_split_rewrites() {
        // Large array containing `(0, fn)()` SequenceExpressions must wrap elements in parens
        // so `__za.push((0, fn)())` does NOT become `__za.push(0, fn())` (2 elements!).
        let mut elems = Vec::with_capacity(450);
        for i in 0..450 {
            elems.push(format!("(0, f)({i})"));
        }
        let arr_src = format!("function f(x) {{ return x + 1; }} var arr = [{}]; var res = arr.length + ':' + arr[0] + ':' + arr[449];", elems.join(","));
        let prepared_arr = prepare_script(&arr_src);
        assert!(prepared_arr.contains("__za.push(("), "array elements must be parenthesized: {}", &prepared_arr[..prepared_arr.len().min(300)]);
        let mut st = compile_script(&prepared_arr).expect("array script compiles");
        st.run_init().unwrap();
        assert_eq!(st.run_script("res").unwrap(), JsValue::String("450:1:450".to_string()));

        // A large split `var` statement containing a `try { function }` MUST still get nested rewrites!
        let mut decls = Vec::with_capacity(140);
        decls.push("run = function() { try { return h(); function h() { return 77; } } catch (e) { return -1; } }".to_string());
        for i in 0..139 {
            decls.push(format!("v{i} = {i}"));
        }
        let split_src = format!("var {}; var got = run();", decls.join(", "));
        let prepared_split = prepare_script(&split_src);
        assert!(prepared_split.contains("try {{"), "nested try-fn rewrite must run after var split: {prepared_split}");
        let mut st2 = compile_script(&prepared_split).expect("split var script compiles");
        st2.run_init().unwrap();
        assert_eq!(st2.run_script("got").unwrap(), JsValue::Number(77.0));
    }

    #[test]
    fn rewrites_in_operator_safely_avoiding_zipp_vm_class_has_memo_bug() {
        let src = r#"
            function __zippIn(k, o) {
                if (o === null || (typeof o !== "object" && typeof o !== "function")) {
                    throw new TypeError("in on non-object");
                }
                var cur = o;
                while (cur !== null) {
                    if (Object.prototype.hasOwnProperty.call(cur, k)) return true;
                    cur = Object.getPrototypeOf(cur);
                }
                return false;
            }
            class C { foo() {} }
            var k = "foo";
            var hasFoo = k in new C();
            var o = {};
            o[k] = 1;
            var chained = (function() { return"a"in{a:1}&&("b"in{b:2}); })();
            var seq = (1, "foo") in new C();
            var commented = "foo"/* in */in/* in */new C();
            var forInSum = 0;
            var obj = { x: 2, y: 3 };
            for (var key in obj) { forInSum += obj[key]; }
            class Priv { #p = 1; has(x) { return #p in x; } }
            var privOk = new Priv().has(new Priv()) && !new Priv().has({});
            var out = [hasFoo, o[k], chained, seq, commented, forInSum, privOk].join(",");
        "#;
        let prepared = prepare_script(src);
        assert!(prepared.contains("__zippIn("), "expected __zippIn rewrite: {prepared}");
        assert!(prepared.contains("for (var key in obj)"), "for..in must stay intact: {prepared}");
        assert!(prepared.contains("#p in x"), "private brand check must stay intact: {prepared}");
        let mut st = compile_script(&prepared).expect("prepared in-rewrite compiles");
        st.run_init().unwrap();
        assert_eq!(
            st.run_script("out").unwrap(),
            JsValue::String("true,1,true,true,true,5,true".to_string())
        );
    }
}
