use super::*;
use std::borrow::Cow;

const EXPRESSION: &str = "$lpeInternalExpression";
const LITERAL: &str = "$lpeInternalLiteral";

pub(super) type SyntaxRoots = Rc<RefCell<Option<Weak<RefCell<TaskRoots>>>>>;
pub(super) type ActiveSyntax = Rc<RefCell<HashMap<(usize, EnvId), Weak<()>>>>;

pub(super) struct ExpressionScope {
    active: ActiveSyntax,
    key: (usize, EnvId),
    _token: Rc<()>,
}

impl Drop for ExpressionScope {
    fn drop(&mut self) {
        self.active.borrow_mut().remove(&self.key);
    }
}

pub(super) struct SyntaxScope {
    slot: SyntaxRoots,
    previous: Option<Weak<RefCell<TaskRoots>>>,
}

impl Drop for SyntaxScope {
    fn drop(&mut self) {
        *self.slot.borrow_mut() = self.previous.take();
    }
}

impl Runtime {
    pub(super) fn enter_expression_scope(
        &self,
        ast: &Ast,
        env: EnvId,
    ) -> Result<Option<ExpressionScope>> {
        if ast.get(EXPRESSION).is_none() {
            return Ok(None);
        }
        let Some(Value::Array(id)) = self.ast_reference(ast)? else {
            return Err(Error::new("InvalidHandle", "Invalid expression reference"));
        };
        let key = (id, env);
        if self
            .active_syntax
            .borrow()
            .get(&key)
            .and_then(Weak::upgrade)
            .is_some()
        {
            return Err(Error::new("TypeError", "Circular AST array"));
        }
        let token = Rc::new(());
        self.active_syntax
            .borrow_mut()
            .insert(key, Rc::downgrade(&token));
        Ok(Some(ExpressionScope {
            active: self.active_syntax.clone(),
            key,
            _token: token,
        }))
    }

    pub(super) fn enter_syntax_scope(&self, roots: &RootGuard) -> SyntaxScope {
        let previous = self
            .syntax_roots
            .borrow_mut()
            .replace(Rc::downgrade(&roots.0));
        SyntaxScope {
            slot: self.syntax_roots.clone(),
            previous,
        }
    }

    pub(super) fn retain_syntax_literal(&self, id: usize) {
        if let Some(roots) = self.syntax_roots.borrow().as_ref().and_then(Weak::upgrade) {
            roots.borrow_mut().literals.push(id);
        }
    }

    fn ast_reference(&self, ast: &Ast) -> Result<Option<Value>> {
        let Some(id) = ast.get(EXPRESSION).or_else(|| ast.get(LITERAL)) else {
            return Ok(None);
        };
        let id = id
            .as_u64()
            .and_then(|id| usize::try_from(id).ok())
            .ok_or_else(|| Error::new("InvalidHandle", "Invalid AST reference"))?;
        let value = self
            .literals
            .borrow(id)
            .ok_or_else(|| Error::new("InvalidHandle", "Expired AST reference"))?;
        self.charge_value(&value)?;
        self.validate_value(&value)?;
        Ok(Some(value.clone()))
    }

    /// Encode native syntax without walking nested arrays. The returned AST is
    /// runtime-local, like `ast_literal`, and must be retained across explicit GC.
    pub fn ast_expression(&mut self, value: Value) -> Result<Ast> {
        if self.depth.get() != 0 || self.controls_active() {
            self.tick()?;
        }
        self.validate_value(&value)?;
        self.charge_items::<Ast>(1)?;
        match value {
            Value::Array(_) => {
                self.charge_intermediate(EXPRESSION.len())?;
                self.charge_items::<Value>(1)?;
                let id = self.literals.insert(value);
                if let Some(roots) = &self.task_roots {
                    roots.borrow_mut().literals.push(id);
                }
                self.retain_syntax_literal(id);
                Ok(json!({(EXPRESSION):id}))
            }
            Value::String(text) => Ok(Ast::String(text)),
            Value::Null => Ok(Ast::Null),
            Value::Bool(value) => Ok(Ast::Bool(value)),
            Value::Number(value)
                if value.is_finite() && !(value == 0.0 && value.is_sign_negative()) =>
            {
                Ok(json!(value))
            }
            value => {
                self.charge_intermediate(LITERAL.len())?;
                self.charge_items::<Value>(1)?;
                Ok(self.ast_literal(value))
            }
        }
    }

    /// Inspect one layer of deferred syntax without evaluating operands. Child
    /// arrays stay deferred; use this instead of `as_array()` in host special
    /// forms that also accept expressions from `eval_value_in`.
    pub fn ast_syntax<'a>(&mut self, ast: &'a Ast) -> Result<Cow<'a, Ast>> {
        if ast.get(EXPRESSION).is_none() {
            return Ok(Cow::Borrowed(ast));
        }
        let value = self.ast_reference(ast)?.unwrap();
        let values = self.array_values(&value)?;
        self.charge_items::<Ast>(values.len())?;
        let mut expressions = Vec::with_capacity(values.len());
        for value in values {
            expressions.push(self.ast_expression(value)?);
        }
        Ok(Cow::Owned(Ast::Array(expressions)))
    }

    /// Read raw syntax as a value without evaluating it. Deferred arrays and
    /// literals retain their original identity, including shared/cyclic values.
    pub fn ast_value(&mut self, ast: &Ast) -> Result<Value> {
        fn convert(rt: &mut Runtime, ast: &Ast, depth: usize) -> Result<Value> {
            if let Some(value) = rt.ast_reference(ast)? {
                return Ok(value);
            }
            if depth >= 256 {
                let error = Error::new("LimitError", "Value conversion nesting limit exceeded");
                return Err(rt
                    .control
                    .borrow()
                    .as_ref()
                    .map_or(error.clone(), |control| control.fail(error)));
            }
            match ast {
                Ast::Array(values) => {
                    rt.control_checkpoint()?;
                    rt.charge_items::<Value>(values.len().saturating_add(1))?;
                    let mut result = Vec::with_capacity(values.len());
                    for value in values {
                        result.push(convert(rt, value, depth + 1)?);
                    }
                    Ok(rt.array(result))
                }
                Ast::Object(values) if !values.contains_key("$lpe") => {
                    rt.control_checkpoint()?;
                    rt.charge_items::<(String, Value)>(values.len())?;
                    let mut result = IndexMap::with_capacity(values.len());
                    for (key, value) in values {
                        rt.charge_intermediate(key.len())?;
                        result.insert(key.clone(), convert(rt, value, depth + 1)?);
                    }
                    Ok(rt.object(result))
                }
                _ => rt.checked_from_json(ast),
            }
        }
        convert(self, ast, 0)
    }

    /// Evaluate native syntax in the existing scope and budget. Like `eval_in`,
    /// this does not start or reset top-level runtime controls.
    pub fn eval_value_in<'a>(
        &'a mut self,
        expression: Value,
        env: EnvId,
        options: &'a EvalOptions,
    ) -> LocalBoxFuture<'a, Result<Value>> {
        Box::pin(async move {
            let ast = self.ast_expression(expression)?;
            let _roots = self.roots(&ast, env);
            self.eval_in(&ast, env, options).await
        })
    }
}
