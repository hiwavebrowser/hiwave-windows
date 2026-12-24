//! `DisposableStack` and `AsyncDisposableStack` (explicit resource management).
//!
//! More information:
//!  - [ECMAScript reference][spec]
//!
//! [spec]: https://tc39.es/proposal-explicit-resource-management/

// HIWAVE PATCH (disposable-stack)

use crate::{
    Context, JsArgs, JsError, JsResult, JsString, JsValue, NativeFunction,
    builtins::{
        BuiltInBuilder, BuiltInConstructor, BuiltInObject, IntrinsicObject,
        error::SuppressedError,
        promise::{Promise, PromiseCapability},
    },
    context::intrinsics::{Intrinsics, StandardConstructor, StandardConstructors},
    js_error, js_string,
    object::{
        FunctionObjectBuilder, JsFunction, JsObject, internal_methods::get_prototype_from_constructor,
    },
    property::Attribute,
    realm::Realm,
    symbol::JsSymbol,
};
use boa_gc::{Finalize, Gc, GcRefCell, Trace};

/// What a stack's resources are disposed with.
///
/// HIWAVE PATCH (using-runtime): `using` declarations share this hint and resource record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Hint {
    Sync,
    Async,
}

/// A `DisposableResource` record.
#[derive(Debug, Clone, Trace, Finalize)]
pub(crate) struct Resource {
    value: JsValue,
    method: Option<JsObject>,
}

/// `[[DisposableState]]` and `[[DisposeCapability]]`.
#[derive(Debug, Trace, Finalize, crate::JsData)]
pub(crate) struct DisposableStack {
    disposed: bool,
    stack: Vec<Resource>,
}

/// `[[AsyncDisposableState]]` and `[[DisposeCapability]]`.
#[derive(Debug, Trace, Finalize, crate::JsData)]
pub(crate) struct AsyncDisposableStack {
    disposed: bool,
    stack: Vec<Resource>,
}

/// The two stacks share their data layout and almost all of their methods.
trait StackData: crate::object::NativeObject + Sized {
    const HINT: Hint;
    const STACK_NAME: &'static str;
    fn new() -> Self;
    fn from_stack(stack: Vec<Resource>) -> Self;
    fn constructors(c: &StandardConstructors) -> &StandardConstructor;
    fn disposed(&self) -> bool;
    fn set_disposed(&mut self);
    fn stack_mut(&mut self) -> &mut Vec<Resource>;
}

macro_rules! stack_data {
    ($t:ident, $hint:expr, $name:literal, $ctor:ident) => {
        impl StackData for $t {
            const HINT: Hint = $hint;
            const STACK_NAME: &'static str = $name;
            fn new() -> Self {
                Self { disposed: false, stack: Vec::new() }
            }
            fn from_stack(stack: Vec<Resource>) -> Self {
                Self { disposed: false, stack }
            }
            fn constructors(c: &StandardConstructors) -> &StandardConstructor {
                c.$ctor()
            }
            fn disposed(&self) -> bool {
                self.disposed
            }
            fn set_disposed(&mut self) {
                self.disposed = true;
            }
            fn stack_mut(&mut self) -> &mut Vec<Resource> {
                &mut self.stack
            }
        }
    };
}
stack_data!(DisposableStack, Hint::Sync, "DisposableStack", disposable_stack);
stack_data!(AsyncDisposableStack, Hint::Async, "AsyncDisposableStack", async_disposable_stack);

/// `RequireInternalSlot`: the stack data of `this`, or a TypeError naming the method.
fn this_stack<T: StackData>(this: &JsValue, method: &str) -> JsResult<JsObject> {
    this.as_object()
        .filter(|o| o.downcast_ref::<T>().is_some())
        .ok_or_else(|| {
            js_error!(TypeError: "{}.prototype.{}: `this` is not a {}", T::STACK_NAME, method, T::STACK_NAME)
        })
}

/// The data of a stack object `this_stack` has already checked (a TypeError, not a panic, if it is not).
fn data_ref<T: StackData>(o: &JsObject) -> JsResult<impl std::ops::Deref<Target = T> + '_> {
    o.downcast_ref::<T>().ok_or_else(|| js_error!(TypeError: "not a {}", T::STACK_NAME))
}

fn data_mut<T: StackData>(o: &JsObject) -> JsResult<impl std::ops::DerefMut<Target = T> + '_> {
    o.downcast_mut::<T>().ok_or_else(|| js_error!(TypeError: "not a {}", T::STACK_NAME))
}

/// `GetDisposeMethod ( V, hint )`.
fn get_dispose_method(v: &JsValue, hint: Hint, context: &mut Context) -> JsResult<Option<JsObject>> {
    match hint {
        // HIWAVE PATCH (using-runtime): name the dispose symbol when it is not callable.
        Hint::Sync => get_dispose_callable(v, JsSymbol::dispose(), context),
        Hint::Async => {
            // a. Let method be ? GetMethod(V, @@asyncDispose).
            if let Some(method) = get_dispose_callable(v, JsSymbol::async_dispose(), context)? {
                return Ok(Some(method));
            }
            // b. If method is undefined, then
            //    i. Set method to ? GetMethod(V, @@dispose).
            let Some(sync) = get_dispose_callable(v, JsSymbol::dispose(), context)? else {
                return Ok(None);
            };
            //    ii. Let closure be a new Abstract Closure that calls method, and returns a promise
            //        resolved with undefined (rejected with what it throws).
            Ok(Some(
                FunctionObjectBuilder::new(
                    context.realm(),
                    NativeFunction::from_copy_closure_with_captures(
                        |this, _args, sync: &JsObject, context| {
                            let capability = PromiseCapability::new(
                                &context.intrinsics().constructors().promise().constructor(),
                                context,
                            )?;
                            match sync.call(this, &[], context) {
                                Ok(_) => {
                                    capability.resolve().call(
                                        &JsValue::undefined(),
                                        &[JsValue::undefined()],
                                        context,
                                    )?;
                                }
                                Err(e) => {
                                    let reason = e.into_opaque(context)?;
                                    capability.reject().call(
                                        &JsValue::undefined(),
                                        &[reason],
                                        context,
                                    )?;
                                }
                            }
                            Ok(capability.promise().clone().into())
                        },
                        sync,
                    ),
                )
                .name(js_string!())
                .length(0)
                .build()
                .into(),
            ))
        }
    }
}

/// HIWAVE PATCH (using-runtime): `GetMethod` that names the dispose symbol when it is not callable.
fn get_dispose_callable(
    v: &JsValue,
    key: JsSymbol,
    context: &mut Context,
) -> JsResult<Option<JsObject>> {
    let func = v.get_v(key.clone(), context)?;
    if func.is_null_or_undefined() {
        return Ok(None);
    }
    func.as_callable()
        .map(Some)
        .ok_or_else(|| js_error!(TypeError: "{} is not a function", key))
}

/// `AddDisposableResource ( disposeCapability, V, hint )` for `use`: `V` has no method yet.
pub(crate) fn add_value(
    stack: &mut Vec<Resource>,
    v: &JsValue,
    hint: Hint,
    context: &mut Context,
) -> JsResult<()> {
    // a. If V is either null or undefined and hint is sync-dispose, then return unused.
    if v.is_null_or_undefined() && hint == Hint::Sync {
        return Ok(());
    }
    // CreateDisposableResource ( V, hint ):
    let resource = if v.is_null_or_undefined() {
        // an async stack records the missing value: disposing it still takes an await.
        Resource { value: JsValue::undefined(), method: None }
    } else {
        // i. If V is not an Object, throw a TypeError exception.
        if !v.is_object() {
            return Err(js_error!(TypeError: "using a value that is not an object as a resource"));
        }
        // ii. Set method to ? GetDisposeMethod(V, hint).
        // iii. If method is undefined, throw a TypeError exception.
        let method = get_dispose_method(v, hint, context)?
            .ok_or_else(|| js_error!(TypeError: "the resource has no dispose method"))?;
        Resource { value: v.clone(), method: Some(method) }
    };
    stack.push(resource);
    Ok(())
}

/// `new_error` with the earlier error `suppressed`, as `DisposeResources` chains them.
fn chain(completion: Option<JsValue>, error: JsValue, context: &mut Context) -> JsValue {
    match completion {
        Some(previous) => SuppressedError::create(error, previous, context).into(),
        None => error,
    }
}

/// `DisposeResources ( disposeCapability, completion )` for a sync stack, from a normal completion.
pub(crate) fn dispose_sync(stack: Vec<Resource>, context: &mut Context) -> JsResult<JsValue> {
    match dispose_sync_completion(stack, None, context)? {
        Some(error) => Err(JsError::from_opaque(error)),
        None => Ok(JsValue::undefined()),
    }
}

/// HIWAVE PATCH (using-runtime): `DisposeResources` starting from an abrupt completion already pending.
pub(crate) fn dispose_sync_completion(
    stack: Vec<Resource>,
    mut completion: Option<JsValue>,
    context: &mut Context,
) -> JsResult<Option<JsValue>> {
    for resource in stack.into_iter().rev() {
        let Some(method) = resource.method.clone() else { continue };
        if let Err(e) = method.call(&resource.value, &[], context) {
            let error = e.into_opaque(context)?;
            completion = Some(chain(completion.take(), error, context));
        }
    }
    Ok(completion)
}

/// The state of an `AsyncDisposableStack.prototype.disposeAsync` in flight.
#[derive(Debug, Trace, Finalize)]
struct AsyncDispose {
    /// Resources not yet disposed; the next is the last.
    stack: Vec<Resource>,
    /// The throw completion so far.
    completion: Option<JsValue>,
    needs_await: bool,
    has_awaited: bool,
    capability: PromiseCapability,
}

type Shared = Gc<GcRefCell<AsyncDispose>>;

/// `Await ( value )`: continue with `continue_dispose` once `value` settles.
fn await_then(state: &Shared, value: JsValue, context: &mut Context) -> JsResult<()> {
    let promise =
        Promise::promise_resolve(&context.intrinsics().constructors().promise().constructor(), value, context)?;
    let on_fulfilled: JsFunction = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_copy_closure_with_captures(
            |_this, _args, state: &Shared, context| {
                continue_dispose(state, context)?;
                Ok(JsValue::undefined())
            },
            state.clone(),
        ),
    )
    .name(js_string!())
    .length(1)
    .build();
    let on_rejected: JsFunction = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_copy_closure_with_captures(
            |_this, args, state: &Shared, context| {
                record(state, args.get_or_undefined(0).clone(), context);
                continue_dispose(state, context)?;
                Ok(JsValue::undefined())
            },
            state.clone(),
        ),
    )
    .name(js_string!())
    .length(1)
    .build();
    let promise = promise.downcast::<Promise>().map_err(|_| js_error!(TypeError: "not a promise"))?;
    Promise::perform_promise_then(&promise, Some(on_fulfilled), Some(on_rejected), None, context);
    Ok(())
}

/// Make `error` the throw completion, suppressing the one it replaces.
fn record(state: &Shared, error: JsValue, context: &mut Context) {
    let previous = state.borrow_mut().completion.take();
    let next = chain(previous, error, context);
    state.borrow_mut().completion = Some(next);
}

/// The loop of `DisposeResources` for an async stack, up to its next `Await`, or to the end.
fn continue_dispose(state: &Shared, context: &mut Context) -> JsResult<()> {
    loop {
        let next = state.borrow_mut().stack.pop();
        let Some(resource) = next else { break };
        match resource.method.clone() {
            Some(method) => match method.call(&resource.value, &[], context) {
                Ok(result) => {
                    // The result is awaited; a throw there is a throw completion too.
                    state.borrow_mut().has_awaited = true;
                    match await_then(state, result, context) {
                        Ok(()) => return Ok(()),
                        Err(e) => {
                            let error = e.into_opaque(context)?;
                            record(state, error, context);
                        }
                    }
                }
                Err(e) => {
                    let error = e.into_opaque(context)?;
                    record(state, error, context);
                }
            },
            None => state.borrow_mut().needs_await = true,
        }
    }
    // After the last resource: a missing value still costs one tick, unless something awaited.
    let (needs, has) = {
        let s = state.borrow();
        (s.needs_await, s.has_awaited)
    };
    if needs && !has {
        state.borrow_mut().has_awaited = true;
        match await_then(state, JsValue::undefined(), context) {
            Ok(()) => return Ok(()),
            Err(e) => {
                let error = e.into_opaque(context)?;
                record(state, error, context);
            }
        }
    }
    let (completion, capability) = {
        let mut s = state.borrow_mut();
        (s.completion.take(), s.capability.clone())
    };
    match completion {
        Some(error) => capability.reject().call(&JsValue::undefined(), &[error], context)?,
        None => capability.resolve().call(&JsValue::undefined(), &[JsValue::undefined()], context)?,
    };
    Ok(())
}

// ---- the shared methods, generic over the two stacks ----

fn construct<T: StackData>(new_target: &JsValue, context: &mut Context) -> JsResult<JsValue> {
    // 1. If NewTarget is undefined, throw a TypeError exception.
    if new_target.is_undefined() {
        return Err(js_error!(TypeError: "{}: cannot call constructor without `new`", T::STACK_NAME));
    }
    // 2. Let disposableStack be ? OrdinaryCreateFromConstructor(NewTarget, "%X.prototype%", « ... »).
    let prototype = get_prototype_from_constructor(new_target, T::constructors, context)?;
    Ok(JsObject::from_proto_and_data_with_shared_shape(context.root_shape(), prototype, T::new())
        .upcast()
        .into())
}

fn use_<T: StackData>(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let value = args.get_or_undefined(0);
    let object = this_stack::<T>(this, "use")?;
    {
        let data = data_ref::<T>(&object)?;
        if data.disposed() {
            return Err(js_error!(ReferenceError: "{}.prototype.use: the stack is already disposed", T::STACK_NAME));
        }
    }
    // GetDisposeMethod can run script: build the record before borrowing the stack again.
    let mut added = Vec::new();
    add_value(&mut added, value, T::HINT, context)?;
    data_mut::<T>(&object)?.stack_mut().append(&mut added);
    Ok(value.clone())
}

fn adopt<T: StackData>(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let value = args.get_or_undefined(0).clone();
    let on_dispose = args.get_or_undefined(1);
    let object = this_stack::<T>(this, "adopt")?;
    if data_ref::<T>(&object)?.disposed() {
        return Err(js_error!(ReferenceError: "{}.prototype.adopt: the stack is already disposed", T::STACK_NAME));
    }
    let callback = on_dispose
        .as_callable()
        .ok_or_else(|| js_error!(TypeError: "{}.prototype.adopt: onDispose is not callable", T::STACK_NAME))?;
    let method = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_copy_closure_with_captures(
            |_this, _args, captures: &(JsObject, JsValue), context| {
                captures.0.call(&JsValue::undefined(), std::slice::from_ref(&captures.1), context)
            },
            (callback.clone(), value.clone()),
        ),
    )
    .name(js_string!())
    .length(0)
    .build();
    data_mut::<T>(&object)?
        .stack_mut()
        .push(Resource { value: JsValue::undefined(), method: Some(method.into()) });
    Ok(value)
}

fn defer<T: StackData>(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let on_dispose = args.get_or_undefined(0);
    let object = this_stack::<T>(this, "defer")?;
    if data_ref::<T>(&object)?.disposed() {
        return Err(js_error!(ReferenceError: "{}.prototype.defer: the stack is already disposed", T::STACK_NAME));
    }
    let callback = on_dispose
        .as_callable()
        .ok_or_else(|| js_error!(TypeError: "{}.prototype.defer: onDispose is not callable", T::STACK_NAME))?;
    let method = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_copy_closure_with_captures(
            |_this, _args, callback: &JsObject, context| {
                callback.call(&JsValue::undefined(), &[], context)
            },
            callback.clone(),
        ),
    )
    .name(js_string!())
    .length(0)
    .build();
    data_mut::<T>(&object)?
        .stack_mut()
        .push(Resource { value: JsValue::undefined(), method: Some(method.into()) });
    Ok(JsValue::undefined())
}

fn move_<T: StackData>(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let object = this_stack::<T>(this, "move")?;
    let stack = {
        let mut data = data_mut::<T>(&object)?;
        if data.disposed() {
            return Err(js_error!(ReferenceError: "{}.prototype.move: the stack is already disposed", T::STACK_NAME));
        }
        data.set_disposed();
        std::mem::take(data.stack_mut())
    };
    // OrdinaryCreateFromConstructor(%X%, "%X.prototype%", ...): the intrinsic, not NewTarget.
    let prototype = T::constructors(context.intrinsics().constructors()).prototype();
    Ok(JsObject::from_proto_and_data_with_shared_shape(
        context.root_shape(),
        prototype,
        T::from_stack(stack),
    )
    .upcast()
    .into())
}

fn disposed_getter<T: StackData>(this: &JsValue, _args: &[JsValue], _context: &mut Context) -> JsResult<JsValue> {
    let object = this_stack::<T>(this, "disposed")?;
    Ok(data_ref::<T>(&object)?.disposed().into())
}

fn proto_attrs() -> Attribute {
    Attribute::WRITABLE | Attribute::NON_ENUMERABLE | Attribute::CONFIGURABLE
}

impl IntrinsicObject for DisposableStack {
    fn init(realm: &Realm) {
        let disposed = BuiltInBuilder::callable(realm, disposed_getter::<Self>)
            .name(js_string!("get disposed"))
            .build();
        let dispose = BuiltInBuilder::callable(realm, Self::dispose).name(js_string!("dispose")).build();
        BuiltInBuilder::from_standard_constructor::<Self>(realm)
            .method(use_::<Self>, js_string!("use"), 1)
            .method(adopt::<Self>, js_string!("adopt"), 2)
            .method(defer::<Self>, js_string!("defer"), 1)
            .method(move_::<Self>, js_string!("move"), 0)
            .property(js_string!("dispose"), dispose.clone(), proto_attrs())
            .property(JsSymbol::dispose(), dispose, proto_attrs())
            .accessor(js_string!("disposed"), Some(disposed), None, Attribute::CONFIGURABLE)
            .property(
                JsSymbol::to_string_tag(),
                Self::NAME,
                Attribute::READONLY | Attribute::NON_ENUMERABLE | Attribute::CONFIGURABLE,
            )
            .build();
    }

    fn get(intrinsics: &Intrinsics) -> JsObject {
        Self::STANDARD_CONSTRUCTOR(intrinsics.constructors()).constructor()
    }
}

impl BuiltInObject for DisposableStack {
    const NAME: JsString = js_string!("DisposableStack");

    const ATTRIBUTE: Attribute = Attribute::WRITABLE.union(Attribute::CONFIGURABLE);
}

impl BuiltInConstructor for DisposableStack {
    const CONSTRUCTOR_ARGUMENTS: usize = 0;
    const PROTOTYPE_STORAGE_SLOTS: usize = 9;
    const CONSTRUCTOR_STORAGE_SLOTS: usize = 0;

    const STANDARD_CONSTRUCTOR: fn(&StandardConstructors) -> &StandardConstructor =
        StandardConstructors::disposable_stack;

    fn constructor(new_target: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
        construct::<Self>(new_target, context)
    }
}

impl DisposableStack {
    /// `DisposableStack.prototype.dispose ( )`
    fn dispose(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
        let object = this_stack::<Self>(this, "dispose")?;
        let stack = {
            let mut data = data_mut::<Self>(&object)?;
            // If the state is disposed, return undefined.
            if data.disposed() {
                return Ok(JsValue::undefined());
            }
            data.set_disposed();
            std::mem::take(data.stack_mut())
        };
        dispose_sync(stack, context)
    }
}

impl IntrinsicObject for AsyncDisposableStack {
    fn init(realm: &Realm) {
        let disposed = BuiltInBuilder::callable(realm, disposed_getter::<Self>)
            .name(js_string!("get disposed"))
            .build();
        let dispose_async =
            BuiltInBuilder::callable(realm, Self::dispose_async).name(js_string!("disposeAsync")).build();
        BuiltInBuilder::from_standard_constructor::<Self>(realm)
            .method(use_::<Self>, js_string!("use"), 1)
            .method(adopt::<Self>, js_string!("adopt"), 2)
            .method(defer::<Self>, js_string!("defer"), 1)
            .method(move_::<Self>, js_string!("move"), 0)
            .property(js_string!("disposeAsync"), dispose_async.clone(), proto_attrs())
            .property(JsSymbol::async_dispose(), dispose_async, proto_attrs())
            .accessor(js_string!("disposed"), Some(disposed), None, Attribute::CONFIGURABLE)
            .property(
                JsSymbol::to_string_tag(),
                Self::NAME,
                Attribute::READONLY | Attribute::NON_ENUMERABLE | Attribute::CONFIGURABLE,
            )
            .build();
    }

    fn get(intrinsics: &Intrinsics) -> JsObject {
        Self::STANDARD_CONSTRUCTOR(intrinsics.constructors()).constructor()
    }
}

impl BuiltInObject for AsyncDisposableStack {
    const NAME: JsString = js_string!("AsyncDisposableStack");

    const ATTRIBUTE: Attribute = Attribute::WRITABLE.union(Attribute::CONFIGURABLE);
}

impl BuiltInConstructor for AsyncDisposableStack {
    const CONSTRUCTOR_ARGUMENTS: usize = 0;
    const PROTOTYPE_STORAGE_SLOTS: usize = 9;
    const CONSTRUCTOR_STORAGE_SLOTS: usize = 0;

    const STANDARD_CONSTRUCTOR: fn(&StandardConstructors) -> &StandardConstructor =
        StandardConstructors::async_disposable_stack;

    fn constructor(new_target: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
        construct::<Self>(new_target, context)
    }
}

impl AsyncDisposableStack {
    /// `AsyncDisposableStack.prototype.disposeAsync ( )`
    fn dispose_async(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
        // 2. Let promiseCapability be ! NewPromiseCapability(%Promise%).
        let capability =
            PromiseCapability::new(&context.intrinsics().constructors().promise().constructor(), context)?;
        let promise: JsValue = capability.promise().clone().into();
        // 3. If asyncDisposableStack does not have [[AsyncDisposableState]], reject with a TypeError.
        let object = match this_stack::<Self>(this, "disposeAsync") {
            Ok(object) => object,
            Err(e) => {
                let reason = e.into_opaque(context)?;
                capability.reject().call(&JsValue::undefined(), &[reason], context)?;
                return Ok(promise);
            }
        };
        let stack = {
            let mut data = data_mut::<Self>(&object)?;
            // 4. If the state is disposed, resolve with undefined and return the promise.
            if data.disposed() {
                drop(data);
                capability.resolve().call(&JsValue::undefined(), &[JsValue::undefined()], context)?;
                return Ok(promise);
            }
            // 5. Set the state to disposed.
            data.set_disposed();
            std::mem::take(data.stack_mut())
        };
        let state: Shared = Gc::new(GcRefCell::new(AsyncDispose {
            stack,
            completion: None,
            needs_await: false,
            has_awaited: false,
            capability,
        }));
        continue_dispose(&state, context)?;
        Ok(promise)
    }
}
