use thin_vec::ThinVec;

use crate::{
    Context, JsValue,
    builtins::OrdinaryObject,
    property::Attribute,
    vm::opcode::{IndexOperand, Operation, RegisterOperand},
};

/// `StoreEmptyObject` implements the Opcode Operation for `Opcode::StoreEmptyObject`
///
/// Operation:
///  - Store empty object `{}` in dst.
#[derive(Debug, Clone, Copy)]
pub(crate) struct StoreEmptyObject;

impl StoreEmptyObject {
    #[inline(always)]
    pub(crate) fn operation(dst: RegisterOperand, context: &mut Context) {
        let o = context
            .intrinsics()
            .templates()
            .ordinary_object()
            .create(OrdinaryObject, Vec::default());
        context.vm.set_register(dst.into(), o.into());
    }
}

impl Operation for StoreEmptyObject {
    const NAME: &'static str = "StoreEmptyObject";
    const INSTRUCTION: &'static str = "INST - StoreEmptyObject";
    const COST: u8 = 1;
}

/// HIWAVE PATCH (obj-literal): `StoreObjectLiteral` implements the Opcode
/// Operation for `Opcode::StoreObjectLiteral`
///
/// Operation:
///  - Store a new object made from the template of a literal site in dst, its
///    storage slots holding the values in the `values` registers.
#[derive(Debug, Clone, Copy)]
pub(crate) struct StoreObjectLiteral;

impl StoreObjectLiteral {
    #[inline(always)]
    pub(crate) fn operation(
        (dst, site, values): (RegisterOperand, IndexOperand, ThinVec<RegisterOperand>),
        context: &mut Context,
    ) {
        let base = context.intrinsics().templates().ordinary_object();
        let base_addr = base.shape().to_addr_usize();
        let site = &context.vm.frame().code_block().literal_sites[usize::from(site)];
        if site.base.get() != base_addr {
            let mut template = base.clone();
            for key in &site.keys {
                template.property(key.clone(), Attribute::all());
            }
            *site.template.borrow_mut() = Some(template);
            site.base.set(base_addr);
        }
        // OBJ-LITERAL-CREATE: the storage is built from the values, once; no
        // `undefined` fill and no per-slot store into the new object.
        let storage: Vec<JsValue> = values
            .iter()
            .map(|r| context.vm.get_register((*r).into()).clone())
            .collect();
        let o = site
            .template
            .borrow()
            .as_ref()
            .expect("built above")
            .create(OrdinaryObject, storage);
        context.vm.set_register(dst.into(), o.into());
    }
}

impl Operation for StoreObjectLiteral {
    const NAME: &'static str = "StoreObjectLiteral";
    const INSTRUCTION: &'static str = "INST - StoreObjectLiteral";
    const COST: u8 = 2;
}
