use boa_ast::scope::Scope;
use boa_gc::{Finalize, GcRefCell, Trace, custom_trace};
use std::cell::RefCell;

use crate::{JsNativeError, JsObject, JsResult, JsValue, builtins::function::OrdinaryFunction};

#[derive(Debug, Trace, Finalize)]
pub(crate) struct FunctionEnvironment {
    bindings: GcRefCell<Vec<Option<JsValue>>>,
    /// HIWAVE PATCH (func-env-alloc): which slots a direct eval added (deletable) and which of them
    /// were deleted. `None` while no slot is eval-added (the usual call: every slot is one the
    /// function was compiled with): no allocation, and 16 bytes of the environment instead of 64.
    #[unsafe_ignore_trace]
    eval_added: RefCell<Option<Box<EvalAdded>>>,
    slots: Box<FunctionSlots>,

    // Safety: Nothing in `Scope` needs tracing.
    #[unsafe_ignore_trace]
    scope: Scope,
}

/// The eval-added (deletable) and deleted flags of a function environment's slots, equal in length.
/// A slot past either list's end is neither.
#[derive(Debug)]
struct EvalAdded {
    deletable: Vec<bool>,
    deleted: Vec<bool>,
}

thread_local! {
    /// HIWAVE PATCH (func-env-alloc): the eval-added lists made on this thread (tests pin that a call
    /// with no eval makes none).
    static EVAL_LISTS_MADE: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The eval-added lists function environments made on this thread so far (`func-env-alloc`).
#[doc(hidden)]
#[must_use]
pub fn eval_lists_made() -> u64 {
    EVAL_LISTS_MADE.with(std::cell::Cell::get)
}

impl EvalAdded {
    fn new() -> Box<Self> {
        EVAL_LISTS_MADE.with(|n| n.set(n.get() + 1));
        Box::new(Self { deletable: Vec::new(), deleted: Vec::new() })
    }

    /// Both lists `len` long, the slots from `from` on deletable.
    fn resize(&mut self, len: usize, from: usize) {
        self.deletable.resize(len, false);
        self.deletable[from.min(len)..].fill(true);
        self.deleted.resize(len, false);
    }
}

impl FunctionEnvironment {
    /// Creates a new `FunctionEnvironment`.
    ///
    /// HIWAVE PATCH (eval-var-per-call): the bindings from `compiled_count` on were added to the
    /// shared scope by other calls' direct evals: they start as eval-added (deletable), as
    /// `extend_from_compile` marks them, so `holds_binding` does not take them for this call's.
    pub(crate) fn new(bindings_count: u32, compiled_count: u32, slots: FunctionSlots, scope: Scope) -> Self {
        let compiled = (compiled_count as usize).min(bindings_count as usize);
        let eval_added = (compiled < bindings_count as usize).then(|| {
            let mut added = EvalAdded::new();
            added.resize(bindings_count as usize, compiled);
            added
        });
        Self {
            bindings: GcRefCell::new(vec![None; bindings_count as usize]),
            eval_added: RefCell::new(eval_added),
            slots: Box::new(slots),
            scope,
        }
    }

    /// Gets the slots of this function environment.
    pub(crate) const fn slots(&self) -> &FunctionSlots {
        &self.slots
    }

    /// Gets the compile time environment of this function environment.
    pub(crate) const fn compile(&self) -> &Scope {
        &self.scope
    }

    /// Gets the binding value from the environment by it's index.
    ///
    /// HIWAVE PATCH (eval-var-per-call): `None` for a slot past this environment's end as for an
    /// uninitialized one. An environment created before another call's direct eval grew the shared
    /// scope is shorter than the indices code compiled after the growth uses.
    pub(crate) fn get(&self, index: u32) -> Option<JsValue> {
        self.bindings.borrow().get(index as usize).cloned().flatten()
    }

    /// Sets the binding value from the environment by index.
    ///
    /// HIWAVE PATCH (eval-var-per-call): a slot past this environment's end (see `get`) is added first,
    /// marked eval-added (deletable) as `extend_from_compile` marks the slots it adds.
    pub(crate) fn set(&self, index: u32, value: JsValue) {
        let i = index as usize;
        let mut bindings = self.bindings.borrow_mut();
        if i >= bindings.len() {
            let old_len = bindings.len();
            bindings.resize(i + 1, None);
            self.eval_added.borrow_mut().get_or_insert_with(EvalAdded::new).resize(i + 1, old_len);
        }
        bindings[i] = Some(value);
    }

    pub(crate) fn extend_from_compile(&self) {
        let compile_bindings_len = self.scope.num_bindings() as usize;
        let mut bindings = self.bindings.borrow_mut();
        let bindings_len = bindings.len();

        if compile_bindings_len <= bindings_len {
            return;
        }

        bindings.resize(compile_bindings_len, None);

        self.eval_added
            .borrow_mut()
            .get_or_insert_with(EvalAdded::new)
            .resize(compile_bindings_len, bindings_len);
    }

    /// HIWAVE PATCH (eval-var-per-call): whether this call's environment holds the binding at `index` of
    /// the shared scope. A binding the function was compiled with is always held (it may still be
    /// uninitialized). One a direct eval added is held only when this call's eval declared it, which
    /// initializes it: a slot past this environment's end, or one `extend_from_compile` added
    /// uninitialized for another call's name, is not held.
    pub(crate) fn holds_binding(&self, index: u32) -> bool {
        let i = index as usize;
        let bindings = self.bindings.borrow();
        let Some(slot) = bindings.get(i) else {
            return false;
        };
        let added = self
            .eval_added
            .borrow()
            .as_ref()
            .is_some_and(|added| added.deletable.get(i).copied().unwrap_or(false));
        !added || slot.is_some()
    }

    pub(crate) fn is_deleted_binding(&self, index: u32) -> bool {
        self.eval_added
            .borrow()
            .as_ref()
            .is_some_and(|added| added.deleted.get(index as usize).copied().unwrap_or_default())
    }

    #[track_caller]
    pub(crate) fn restore_deleted_binding(&self, index: u32) {
        let index = index as usize;
        if let Some(added) = self.eval_added.borrow_mut().as_mut()
            && let Some(deleted) = added.deleted.get_mut(index)
        {
            *deleted = false;
        }
    }

    #[track_caller]
    pub(crate) fn delete_binding(&self, index: u32) -> bool {
        let index = index as usize;

        let mut eval_added = self.eval_added.borrow_mut();
        let Some(added) = eval_added.as_mut() else {
            return false;
        };
        if added.deleted.get(index).copied().unwrap_or_default() {
            return true;
        }
        if !added.deletable.get(index).copied().unwrap_or_default() {
            return false;
        }

        self.bindings.borrow_mut()[index] = None;
        added.deleted[index] = true;
        true
    }

    /// `BindThisValue`
    ///
    /// Sets the given value as the `this` binding of the environment.
    /// Returns `false` if the `this` binding has already been initialized.
    ///
    /// More information:
    ///  - [ECMAScript specification][spec]
    ///
    /// [spec]: https://tc39.es/ecma262/#sec-bindthisvalue
    pub(crate) fn bind_this_value(&self, value: JsObject) -> JsResult<()> {
        let mut this = self.slots.this.borrow_mut();
        match &*this {
            ThisBindingStatus::Lexical => {
                unreachable!("1. Assert: envRec.[[ThisBindingStatus]] is not lexical.")
            }
            ThisBindingStatus::Initialized(_) => {
                // 2. If envRec.[[ThisBindingStatus]] is initialized, throw a ReferenceError exception.
                return Err(JsNativeError::reference()
                    .with_message("cannot reinitialize `this` binding")
                    .into());
            }
            ThisBindingStatus::Uninitialized => {
                // 3. Set envRec.[[ThisValue]] to V.
                // 4. Set envRec.[[ThisBindingStatus]] to initialized.
                *this = ThisBindingStatus::Initialized(value.into());
            }
        }

        // 5. Return V.
        Ok(())
    }

    /// `HasSuperBinding`
    ///
    /// Returns `true` if the environment has a `super` binding.
    ///
    /// More information:
    ///  - [ECMAScript specification][spec]
    ///
    /// [spec]: https://tc39.es/ecma262/#sec-function-environment-records-hassuperbinding
    ///
    /// # Panics
    ///
    /// Panics if the function object of the environment is not a function.
    #[track_caller]
    pub(crate) fn has_super_binding(&self) -> bool {
        // 1.If envRec.[[ThisBindingStatus]] is lexical, return false.
        if matches!(&*self.slots.this.borrow(), ThisBindingStatus::Lexical) {
            return false;
        }

        // 2. If envRec.[[FunctionObject]].[[HomeObject]] is undefined, return false; otherwise, return true.
        self.slots
            .function_object
            .downcast_ref::<OrdinaryFunction>()
            .expect("function object must be function")
            .get_home_object()
            .is_some()
    }

    /// `HasThisBinding`
    ///
    /// Returns `true` if the environment has a `this` binding.
    ///
    /// More information:
    ///  - [ECMAScript specification][spec]
    ///
    /// [spec]: https://tc39.es/ecma262/#sec-function-environment-records-hasthisbinding
    pub(crate) fn has_this_binding(&self) -> bool {
        // 1. If envRec.[[ThisBindingStatus]] is lexical, return false; otherwise, return true.
        !matches!(&*self.slots.this.borrow(), ThisBindingStatus::Lexical)
    }

    /// `GetThisBinding`
    ///
    /// Returns the `this` binding of the current environment.
    ///
    /// Differs slightly from the spec where lexical this (arrow functions) doesn't get asserted,
    /// but instead is returned as `None`.
    ///
    /// More information:
    ///  - [ECMAScript specification][spec]
    ///
    /// [spec]: https://tc39.es/ecma262/#sec-function-environment-records-getthisbinding
    pub(crate) fn get_this_binding(&self) -> JsResult<Option<JsValue>> {
        match &*self.slots.this.borrow() {
            ThisBindingStatus::Lexical => Ok(None),
            // 2. If envRec.[[ThisBindingStatus]] is uninitialized, throw a ReferenceError exception.
            ThisBindingStatus::Uninitialized => Err(JsNativeError::reference()
                .with_message(
                    "Must call super constructor in derived \
                    class before accessing 'this' or returning from derived constructor",
                )
                .into()),
            // 3. Return envRec.[[ThisValue]].
            ThisBindingStatus::Initialized(this) => Ok(Some(this.clone())),
        }
    }
}

/// Describes the status of a `this` binding in function environments.
#[derive(Clone, Debug, Finalize)]
pub(crate) enum ThisBindingStatus {
    /// Function doesn't have a `this` binding. (arrow functions and async arrow functions)
    Lexical,
    /// Function has a `this` binding, but is uninitialized. (derived constructors)
    Uninitialized,
    /// Function has an initialized `this` binding. (base constructors and most callable objects)
    Initialized(JsValue),
}

unsafe impl Trace for ThisBindingStatus {
    custom_trace!(this, mark, {
        match this {
            Self::Initialized(obj) => mark(obj),
            Self::Lexical | Self::Uninitialized => {}
        }
    });
}

/// Holds the internal slots of a function environment.
#[derive(Clone, Debug, Trace, Finalize)]
pub(crate) struct FunctionSlots {
    /// The `[[ThisValue]]` and `[[ThisBindingStatus]]`  internal slots.
    this: GcRefCell<ThisBindingStatus>,

    /// The `[[FunctionObject]]` internal slot.
    function_object: JsObject,

    /// The `[[NewTarget]]` internal slot.
    new_target: Option<JsObject>,
}

impl FunctionSlots {
    /// Creates a new `FunctionSluts`.
    pub(crate) fn new(
        this: ThisBindingStatus,
        function_object: JsObject,
        new_target: Option<JsObject>,
    ) -> Self {
        Self {
            this: GcRefCell::new(this),
            function_object,
            new_target,
        }
    }

    /// Returns the value of the `[[FunctionObject]]` internal slot.
    pub(crate) const fn function_object(&self) -> &JsObject {
        &self.function_object
    }

    /// Returns the value of the `[[NewTarget]]` internal slot.
    pub(crate) const fn new_target(&self) -> Option<&JsObject> {
        self.new_target.as_ref()
    }
}
