use crate::bytecompiler::{Access, ByteCompiler, FunctionSpec, MethodKind, Register};
use boa_ast::{
    Expression,
    expression::literal::{ObjectLiteral, PropertyDefinition},
    property::{MethodDefinitionKind, PropertyName},
};
use crate::{bytecompiler::ToJsString, property::PropertyKey, vm::{LiteralSite, opcode::RegisterOperand}};
use boa_interner::Sym;
use thin_vec::ThinVec;

/// HIWAVE PATCH (obj-literal): the most properties a literal compiled to one
/// `StoreObjectLiteral` may have (see `object_literal_template_keys`).
pub(crate) const OBJECT_LITERAL_TEMPLATE_MAX: usize = 16;

impl ByteCompiler<'_> {
    /// HIWAVE PATCH (obj-literal): the template keys of a literal whose
    /// properties are all plain data properties with string keys (`name:
    /// value`, shorthand `name`; no `__proto__`, computed key, method,
    /// accessor, spread or array-index key), and each property's slot. A
    /// repeated key keeps its first slot. `None` for any other literal, and
    /// for one with more than `OBJECT_LITERAL_TEMPLATE_MAX` properties: the
    /// opcode keeps every value live in a register until it runs, and the
    /// key and in-place checks here are quadratic in the property count, so
    /// a big data literal (inline JSON-like config) takes the per-property
    /// defines.
    pub(crate) fn object_literal_template_keys(&self, literal: &ObjectLiteral) -> Option<(Vec<PropertyKey>, Vec<usize>)> {
        if literal.properties().len() > OBJECT_LITERAL_TEMPLATE_MAX {
            return None;
        }
        let mut keys: Vec<PropertyKey> = Vec::new();
        let mut slots = Vec::with_capacity(literal.properties().len());
        for property in literal.properties() {
            let sym = match property {
                PropertyDefinition::IdentifierReference(ident) => ident.sym(),
                PropertyDefinition::Property(PropertyName::Literal(name), _) if *name != Sym::__PROTO__ => name.sym(),
                _ => return None,
            };
            let key = PropertyKey::from(sym.to_js_string(self.interner()));
            if matches!(key, PropertyKey::Index(_)) {
                return None;
            }
            let slot = match keys.iter().position(|k| *k == key) {
                Some(slot) => slot,
                None => {
                    keys.push(key);
                    keys.len() - 1
                }
            };
            slots.push(slot);
        }
        (!keys.is_empty()).then_some((keys, slots))
    }

    /// HIWAVE PATCH (obj-literal): a literal with template keys (above) is
    /// one `StoreObjectLiteral` from a template of its final shape, after its
    /// values are evaluated in source order; a repeated key keeps its first
    /// slot and its last value, as the per-property defines do. Creating the
    /// object last is unobservable: no value can reach it, and a throw or a
    /// `yield` part-way leaves nothing behind. It also writes `dst` only with
    /// its last instruction (`writes_dst_last`).
    ///
    /// OBJ-LITERAL-CREATE: a value that is a local variable in a register is
    /// read from that register by the opcode, with no copy, when no later
    /// value can assign that variable (`may_assign_name`), so the opcode
    /// still sees the value it had when its property was evaluated.
    fn compile_object_literal_from_template(&mut self, literal: &ObjectLiteral, dst: &Register) -> bool {
        let Some((keys, slots)) = self.object_literal_template_keys(literal) else {
            return false;
        };
        let properties = literal.properties();
        // Whether a value after property `i` may assign the variable `name`.
        let assigned_later = |i: usize, name: Sym| {
            properties[i + 1..].iter().any(
                |p| matches!(p, PropertyDefinition::Property(_, expr) if Self::may_assign_name(expr, name)),
            )
        };
        let mut values = vec![None; keys.len()];
        let mut temps = Vec::new();
        for (i, (property, &slot)) in properties.iter().zip(&slots).enumerate() {
            let last_for_slot = !slots[i + 1..].contains(&slot);
            let ident = match property {
                PropertyDefinition::IdentifierReference(ident) => Some(*ident),
                PropertyDefinition::Property(_, Expression::Identifier(ident)) => Some(*ident),
                _ => None,
            };
            if last_for_slot
                && let Some(ident) = ident
                && !assigned_later(i, ident.sym())
                && let Some(reg) = self.local_register_of(ident)
            {
                values[slot] = Some(RegisterOperand::from(reg));
                continue;
            }
            let value = self.register_allocator.alloc();
            match property {
                PropertyDefinition::IdentifierReference(ident) => {
                    self.access_get(Access::Variable { name: *ident }, &value);
                }
                PropertyDefinition::Property(_, expr) => self.compile_expr(expr, &value),
                _ => unreachable!("checked by object_literal_template_keys"),
            }
            if last_for_slot {
                values[slot] = Some(value.variable());
                temps.push(value);
            } else {
                self.register_allocator.dealloc(value);
            }
        }
        let site = self.literal_sites.len() as u32;
        self.literal_sites.push(LiteralSite::new(keys.into_boxed_slice()));
        let values: ThinVec<RegisterOperand> = values
            .into_iter()
            .map(|v| v.expect("every slot has a last value"))
            .collect();
        self.bytecode.emit_store_object_literal(dst.variable(), site.into(), values);
        for value in temps {
            self.register_allocator.dealloc(value);
        }
        true
    }

    pub(crate) fn compile_object_literal(&mut self, literal: &ObjectLiteral, dst: &Register) {
        // HIWAVE PATCH (obj-literal)
        if self.compile_object_literal_from_template(literal, dst) {
            return;
        }
        // END HIWAVE PATCH
        self.bytecode.emit_store_empty_object(dst.variable());

        for property in literal.properties() {
            match property {
                PropertyDefinition::IdentifierReference(ident) => {
                    let value = self.register_allocator.alloc();
                    self.access_get(Access::Variable { name: *ident }, &value);
                    let index = self.get_or_insert_name(ident.sym());
                    self.bytecode.emit_define_own_property_by_name(
                        dst.variable(),
                        value.variable(),
                        index.into(),
                    );
                    self.register_allocator.dealloc(value);
                }
                PropertyDefinition::Property(name, expr) => match name {
                    PropertyName::Literal(name) => {
                        let value = self.register_allocator.alloc();
                        self.compile_expr(expr, &value);
                        if *name == Sym::__PROTO__ && !self.json_parse {
                            self.bytecode
                                .emit_set_prototype(dst.variable(), value.variable());
                        } else {
                            let index = self.get_or_insert_name(name.sym());
                            self.bytecode.emit_define_own_property_by_name(
                                dst.variable(),
                                value.variable(),
                                index.into(),
                            );
                        }
                        self.register_allocator.dealloc(value);
                    }
                    PropertyName::Computed(name_node) => {
                        let key = self.register_allocator.alloc();
                        self.compile_expr(name_node, &key);
                        self.bytecode
                            .emit_to_property_key(key.variable(), key.variable());
                        let function = self.register_allocator.alloc();
                        self.compile_expr(expr, &function);
                        if expr.is_anonymous_function_definition() {
                            self.bytecode.emit_set_function_name(
                                function.variable(),
                                key.variable(),
                                0u32.into(),
                            );
                        }
                        self.bytecode.emit_define_own_property_by_value(
                            function.variable(),
                            key.variable(),
                            dst.variable(),
                        );
                        self.register_allocator.dealloc(key);
                        self.register_allocator.dealloc(function);
                    }
                },
                PropertyDefinition::MethodDefinition(m) => {
                    let kind = match m.kind() {
                        MethodDefinitionKind::Get => MethodKind::Get,
                        MethodDefinitionKind::Set => MethodKind::Set,
                        _ => MethodKind::Ordinary,
                    };
                    match m.name() {
                        PropertyName::Literal(name) => {
                            let method = self.object_method(m.into(), kind);
                            self.bytecode
                                .emit_set_home_object(method.variable(), dst.variable());
                            let index = self.get_or_insert_name(name.sym());
                            match kind {
                                MethodKind::Get => self.bytecode.emit_set_property_getter_by_name(
                                    dst.variable(),
                                    method.variable(),
                                    index.into(),
                                ),
                                MethodKind::Set => self.bytecode.emit_set_property_setter_by_name(
                                    dst.variable(),
                                    method.variable(),
                                    index.into(),
                                ),
                                MethodKind::Ordinary => {
                                    self.bytecode.emit_define_own_property_by_name(
                                        dst.variable(),
                                        method.variable(),
                                        index.into(),
                                    );
                                }
                            }
                            self.register_allocator.dealloc(method);
                        }
                        PropertyName::Computed(name_node) => {
                            self.compile_object_literal_computed_method(
                                name_node,
                                m.into(),
                                kind,
                                dst,
                            );
                        }
                    }
                }
                PropertyDefinition::SpreadObject(expr) => {
                    let source = self.register_allocator.alloc();
                    self.compile_expr(expr, &source);
                    self.bytecode.emit_copy_data_properties(
                        dst.variable(),
                        source.variable(),
                        ThinVec::new(),
                    );
                    self.register_allocator.dealloc(source);
                }
                PropertyDefinition::CoverInitializedName(_, _) => {
                    unreachable!("invalid assignment pattern in object literal")
                }
            }
        }
    }

    fn compile_object_literal_computed_method(
        &mut self,
        expr: &Expression,
        function: FunctionSpec<'_>,
        kind: MethodKind,
        object: &Register,
    ) {
        let key = self.register_allocator.alloc();
        self.compile_expr(expr, &key);

        self.bytecode
            .emit_to_property_key(key.variable(), key.variable());

        let method = self.object_method(function, kind);
        let value: u32 = match kind {
            MethodKind::Get => 1,
            MethodKind::Set => 2,
            MethodKind::Ordinary => 0,
        };

        self.bytecode
            .emit_set_function_name(method.variable(), key.variable(), value.into());
        self.bytecode
            .emit_set_home_object(method.variable(), object.variable());

        match kind {
            MethodKind::Get => self.bytecode.emit_set_property_getter_by_value(
                method.variable(),
                key.variable(),
                object.variable(),
            ),
            MethodKind::Set => self.bytecode.emit_set_property_setter_by_value(
                method.variable(),
                key.variable(),
                object.variable(),
            ),
            MethodKind::Ordinary => self.bytecode.emit_define_own_property_by_value(
                method.variable(),
                key.variable(),
                object.variable(),
            ),
        }

        self.register_allocator.dealloc(key);
        self.register_allocator.dealloc(method);
    }
}
