mod async_lowering;

/// Exposed for the mirror-wide lowering check tests.
#[doc(hidden)]
pub use async_lowering::lower_async_await as lower_async_for_test;
#[doc(hidden)]
pub use async_lowering::lower_async_unchecked as lower_async_unchecked_for_test;
#[doc(hidden)]
pub use async_lowering::statement_spans as statement_spans_for_test;
#[doc(hidden)]
pub use async_lowering::{lowering_guard_count, reset_lowering_guard_count};
pub mod builtins;
pub mod census;
pub mod compiler;
pub mod error;
pub mod gc;
pub mod intern;
pub mod lexer;
pub mod parser;
pub mod runtime;
pub mod value;
pub mod vm;

pub use error::{JSError, JSResult};

/// Live-value census: counts of the engine values that currently exist, by
/// kind. Diagnostics for memory investigations and regression tests.
pub fn live_census() -> String {
    census::report()
}

/// Total bytecode opcodes executed so far (diagnostics).
pub fn executed_opcodes() -> u64 {
    vm::VM::executed_opcodes()
}
/// Attribution counters for memory investigations (`PIXI_LEAK_DEBUG`).
pub fn leak_attribution(limit: usize) -> String {
    census::attribution_report(limit)
}

/// Callable-object cache size (diagnostics for memory investigations).
pub fn cached_callable_objects() -> usize {
    vm::VM::cached_callable_objects()
}

/// Microtask jobs dropped because a queue or drain was full (diagnostics).
pub fn dropped_jobs() -> u64 {
    vm::VM::dropped_jobs()
}

pub use value::JSValue;
// Re-export native function type for convenience in tests and builtins
pub use value::jsvalue::NativeFunctionType;

// テストで使用するための再エクスポート
pub use compiler::{Compiler, Opcode};
pub use lexer::{Lexer, TokenKind};
pub use parser::Parser;

/// Static module requests found in a module's top-level statements.
#[derive(Debug, Default, Clone)]
pub struct ModuleDependencies {
    /// Raw specifiers of `import ... from` and `export ... from` statements.
    pub imports: Vec<String>,
    /// Raw specifiers of `export * from` statements.
    pub export_all: Vec<String>,
}

/// Parses `source` and returns its static module requests.
///
/// The caller resolves each specifier against the module's own URL and fetches
/// the dependency. Dynamic `import()` calls are not static requests; the host
/// handles them when they run.
pub fn module_dependencies(source: &str) -> JSResult<ModuleDependencies> {
    use parser::Statement;
    let program = Parser::new(Lexer::new(source))?.parse()?;
    let mut dependencies = ModuleDependencies::default();
    for statement in &program.body {
        match statement {
            Statement::ImportDeclaration { source, .. } => {
                dependencies.imports.push(source.clone());
            }
            Statement::ExportNamedDeclaration {
                source: Some(source),
                ..
            } => dependencies.imports.push(source.clone()),
            Statement::ExportAllDeclaration { source } => {
                dependencies.export_all.push(source.clone());
            }
            _ => {}
        }
    }
    Ok(dependencies)
}

#[derive(Default)]
pub struct EvalOptions {
    pub dump_ast: bool,
    pub dump_bytecode: bool,
}

/// メインインターフェース
pub struct JSEngine {
    /// 仮想マシンインスタンス
    vm: vm::VM,
    /// Engine-lifetime name interning table shared by all compilations.
    ///
    /// `NameId` values are table-local, and lexical environment bindings store
    /// `NameId` keys that persist across `eval` calls. Sharing a single table
    /// for the whole engine keeps binding keys and every compiled chunk's
    /// `NameId`s in the same namespace.
    intern: std::rc::Rc<std::cell::RefCell<intern::InternTable>>,
}

impl JSEngine {
    /// 新しいJSエンジンインスタンスを作成
    pub fn new() -> Self {
        Self {
            vm: vm::VM::new(),
            intern: std::rc::Rc::new(std::cell::RefCell::new(intern::InternTable::new())),
        }
    }

    /// JavaScriptコードを評価
    pub fn eval_with_options(&mut self, source: &str, options: &EvalOptions) -> JSResult<JSValue> {
        self.vm.last_error_pc = None;
        self.vm.last_error_fn = None;
        self.vm.last_error_stack.clear();
        self.vm.last_error_variables.clear();
        self.vm.current_pc = 0;
        let lowered_source = async_lowering::lower_async_await(source);
        let bytecode = self.compile_with_options(&lowered_source, options)?;
        self.execute(&bytecode, None)
    }

    /// JavaScriptコードを評価
    pub fn eval(&mut self, source: &str) -> JSResult<JSValue> {
        self.eval_with_options(source, &EvalOptions::default())
    }

    /// Evaluates an ES module body in its own lexical environment.
    ///
    /// The host installs `__pixi_module_imports__` and
    /// `__pixi_module_exports__` on the global object before calling this: the
    /// compiler binds imports from the former and records exports in the
    /// latter. Top-level `const`/`let` bindings stay module-local.
    pub fn eval_module(&mut self, source: &str) -> JSResult<JSValue> {
        self.eval_module_at(source, None)
    }

    /// Like [`Self::eval_module`], but binds `import.meta.url` to `url` for the
    /// module and for the functions it defines.
    pub fn eval_module_at(&mut self, source: &str, url: Option<&str>) -> JSResult<JSValue> {
        self.vm.last_error_pc = None;
        self.vm.last_error_fn = None;
        self.vm.last_error_stack.clear();
        self.vm.last_error_variables.clear();
        self.vm.current_pc = 0;
        let lowered_source = async_lowering::lower_async_await(source);
        let ast = parser::Parser::new(Lexer::new(&lowered_source))?.parse()?;
        let mut compiler = compiler::Compiler::with_shared_intern(std::rc::Rc::clone(&self.intern));
        if let Some(url) = url {
            compiler.set_script_url(url);
        }
        let bytecode = compiler.compile_module(ast)?;
        self.vm.execute_module(&bytecode)
    }

    /// JavaScriptソースを lex → parse → compile してバイトコードを生成します。
    ///
    /// 生成した [`BytecodeChunk`] は [`execute`](Self::execute) で繰り返し実行できます。
    pub fn compile(&mut self, source: &str) -> JSResult<compiler::BytecodeChunk> {
        self.compile_with_options(source, &EvalOptions::default())
    }

    /// `dump_ast` / `dump_bytecode` オプション付きでバイトコードを生成します。
    pub fn compile_with_options(
        &self,
        source: &str,
        options: &EvalOptions,
    ) -> JSResult<compiler::BytecodeChunk> {
        let ast = parser::Parser::new(Lexer::new(source))?.parse()?;

        if options.dump_ast {
            println!("=== AST ===");
            ast.dump();
        }

        let bytecode = compiler::Compiler::with_shared_intern(std::rc::Rc::clone(&self.intern))
            .compile(ast)?;

        if options.dump_bytecode {
            println!("=== BYTECODE ===");

            for (i, op) in bytecode.code.iter().enumerate() {
                println!("{:04}: {:?}", i, op);
            }
        }

        Ok(bytecode)
    }

    /// コンパイル済みバイトコードを現在の VM 状態で実行します。
    ///
    /// `resume_pc` が `Some(pc)` の場合、そのプログラムカウンタから実行を再開します（yield 後の復帰用）。
    /// `None` の場合は先頭から実行します。
    pub fn execute(
        &mut self,
        bytecode: &compiler::BytecodeChunk,
        resume_pc: Option<u64>,
    ) -> JSResult<JSValue> {
        self.vm.execute(bytecode, resume_pc.map(|p| p as usize))
    }

    pub fn global_mut(
        &mut self,
    ) -> &mut std::rc::Rc<std::cell::RefCell<crate::value::jsobject::JSObject>> {
        &mut self.vm.global_object
    }

    /// Returns the underlying VM.
    ///
    /// The host reads `vm.host` (the shared host-data slot) to access its own
    /// state from outside a native-function call.
    pub fn vm(&self) -> &vm::VM {
        &self.vm
    }

    /// Mutable access to the underlying VM.
    pub fn vm_mut(&mut self) -> &mut vm::VM {
        &mut self.vm
    }

    /// Sets the host data.
    ///
    /// Stores arbitrary host state (e.g. the browser DOM tree) as
    /// `Rc<RefCell<dyn Any>>` in the VM. Native functions read it via
    /// `downcast_ref` on `vm.host`.
    pub fn set_host(&mut self, host: std::rc::Rc<std::cell::RefCell<dyn std::any::Any>>) {
        self.vm.host = Some(host);
    }

    /// Bytecode position of the last terminal error (if any).
    pub fn last_error_pc(&self) -> Option<usize> {
        self.vm.last_error_pc()
    }

    /// Name of the innermost function where the last terminal error originated.
    pub fn last_error_fn(&self) -> Option<&str> {
        self.vm.last_error_fn()
    }

    /// Function-name call stack (innermost first) at the terminal error.
    pub fn last_error_stack(&self) -> &[String] {
        self.vm.last_error_stack()
    }

    /// Local variables captured at the most recent terminal error.
    pub fn last_error_variables(&self) -> &[(String, String)] {
        self.vm.last_error_variables()
    }

    /// Calls a JS function value from Rust.
    ///
    /// `callee` must be `JSValue::Function`, `JSValue::NativeFunction`, or
    /// `JSValue::BoundFunction`.
    pub fn call(
        &mut self,
        callee: JSValue,
        this: JSValue,
        args: Vec<JSValue>,
    ) -> JSResult<JSValue> {
        self.vm.call(callee, this, args)
    }

    /// Enqueues a callable job for execution at the next host checkpoint.
    pub fn enqueue_job(&mut self, callback: JSValue, this: JSValue, args: Vec<JSValue>) {
        self.vm.enqueue_job(callback, this, args);
    }

    /// Runs all queued jobs, including jobs enqueued while draining the queue.
    pub fn run_jobs(&mut self) -> JSResult<()> {
        self.vm.run_jobs()
    }

    /// Returns whether any asynchronous jobs are still waiting to run.
    pub fn has_pending_jobs(&self) -> bool {
        self.vm.has_pending_jobs()
    }

    /// Jobs run by the most recent [`JSEngine::run_jobs`] call (diagnostics).
    pub fn last_checkpoint_jobs(&self) -> usize {
        self.vm.last_checkpoint_jobs()
    }

    /// Jobs still queued after the most recent [`JSEngine::run_jobs`] call.
    pub fn last_checkpoint_pending(&self) -> usize {
        self.vm.last_checkpoint_pending()
    }

    /// Snapshot of the engine's bookkeeping sizes (memory diagnostics).
    pub fn diagnostics(&self) -> vm::VmDiagnostics {
        self.vm.diagnostics()
    }
}

impl Default for JSEngine {
    fn default() -> Self {
        Self::new()
    }
}
