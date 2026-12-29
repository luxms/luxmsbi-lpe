/**
 * LuxPath expressions parser
 *
 * VERSION: 1.0.1
 *
 * DVD: added sexpr property to the token as array to keep s-expressions.
 *      arity and first, second etc will be removed
 *
 */

// Parser for Simplified JavaScript written in Simplified JavaScript
// From Top Down Operator Precedence
// http://javascript.crockford.com/tdop/index.html
// http://crockford.com/javascript/tdop/tdop.html
// Douglas Crockford
// 2010-06-26
//////////////////////////////////////////////////
// Later hacked to parse LPE instead of JavaScript
// Dmitry Dorofeev
// 2017-01-20


/*
lbp = left binding power
rbp = right binding power
nud = null denotation
led = left denotation
std = statement denotation
*/


import { isArray, isHash } from './lib/utils';
import { tokenize, makeError, LPESyntaxError, expressionKeyword, CHAIN_OPERATORS } from './lpel';

/**
 *
 * @param {EvalOptions} opt
 * @returns {function(*): null|*|{sexpr: string[]}}
 */
const make_parse = function (opt = {}) {
  const squareBrackets = opt.squareBrackets ?? false;                           // by default - ! squareBrackets
  let options = opt;

  var m_symbol_table = {};
  var m_token;
  var m_tokens;
  var m_token_nr;
  var m_source;

  // стэк для типов выражений
  var m_expr_scope = { pop: function () {}};  // для разбора логических выражений типа (A and B or C)

  // для хранения алиасов для операций
  var m_operator_aliases = {};

  var operator_alias = function(from, to) {
    m_operator_aliases[from] = to;
  };

  var itself = function () {
    return this;
  };

  let scope = {
    find: function (n) {
      var e = this, o;
      var s = Object.create(original_symbol);
      s.nud      = itself;
      s.led      = null;
      s.lbp      = 0;
      return s;
    },
  };

  var expr_logical_scope = {
    pop: function () {
      m_expr_scope = this.parent;
    },
    parent: null,
    tp: "logical"
  };

  var expr_lpe_scope = {
    pop: function () {
      m_expr_scope = this.parent;
    },
    parent: null,
    tp: "lpe"
  };

  const new_expression_scope = function (tp) {
    const s = m_expr_scope;
    m_expr_scope = Object.create(tp === "logical" ? expr_logical_scope : expr_lpe_scope);
    m_expr_scope.parent = s;
    return m_expr_scope;
  };

  // After a comma, NOT may also be a bare argument name. Check for a prefix
  // parse rule so NOT -x, NOT !x and NOT (x) work in every argument position.
  const startsOperand = (tokens, index) => {
    const token = tokens[tokens[index]?.type === 'LF' ? index + 1 : index];
    return token && (token.type !== 'operator' || m_symbol_table[token.value]?.nud !== original_symbol.nud);
  };

  const advance = function (expected, context) {
    var a, o, v;
    if (expected && m_token.id !== expected) {
      makeError(m_token, "Got " + m_token.value + " but expected '" + expected + "'.");
    }
    // A word used as an operator continues onto the next line, a name ends the statement.
    if (m_tokens[m_token_nr]?.type === 'LF' && m_token?.arity === 'operator' && expressionKeyword(m_token.value)) m_token_nr++;
    if (m_token_nr >= m_tokens.length) {
      m_token = m_symbol_table["(end)"];
      return;
    }
    let t = m_tokens[m_token_nr];
    m_token_nr++;
    v = t.value;
    a = t.type === 'member' ? 'name' : t.type;

    const next = m_tokens[m_token_nr];
    const word = a === 'name' ? expressionKeyword(v) : undefined;
    const followsOperand = m_token?.arity === 'name' || m_token?.arity === 'literal' || [')', ']', '}'].includes(m_token?.id);
    // RETURN[x] after a VAR binding starts the result, even after a separator.
    const table = next?.type === 'string_column' && (a === 'name'
      ? !word || !followsOperand && context !== 'binding' && t.to === next.from
      : a === 'string_single' && v.length === 2);
    if (table) {
      m_token_nr++;
      o = m_symbol_table['(string_literal_column)'];
      t = {...t, to: next.to};
      v = ['[]', next.value, a === 'name' ? v : v[1]];
      a = 'literal';
    } else if (t.type === 'member') {
      // Keep the existing x.not(expr) form. Native methods after ~> use the exact name.
      o = v === 'not' && next?.value === '(' && m_token.id !== '~>' ? m_symbol_table.not : scope.find(v);
    } else if (a === 'name') {
      // DAX hosts may provide true() and false() while bare booleans stay literals.
      if (v === 'null' || ((v === 'true' || v === 'false') && next?.value !== '(')) {
        o = m_symbol_table[v];
        a = "literal";
      } else if (next?.value === '=' && (context === 'argument' || m_token?.id === '{')) {
        // A named argument or object key can have the same spelling as a keyword.
        o = scope.find(v);
      } else if (word === 'var' && next?.value !== '(') {
        v = 'VAR';
        o = m_symbol_table[v];
        a = 'operator';
      } else if (v === 'RETURN') {
        o = m_symbol_table[v];
      } else if (word === 'not' && startsOperand(m_tokens, m_token_nr) && (v === 'not' || t.to < next.from || !['(', '.'].includes(next.value))) {
        // NOT(x) names a host function. NOT (x) and NOT x are negations.
        v = 'not';
        o = m_symbol_table[v];
        a = 'operator';
      } else if (followsOperand && ['and', 'or', 'in', 'is'].includes(word)) {
        v = word;
        o = m_symbol_table[v];
        a = 'operator';
      } else {
        o = scope.find(v);
      }
    } else if (a === "operator") {
      o = m_symbol_table[v];
      if (!o) {
        makeError(t, "Unknown operator.");
      }
    } else if (a === 'string_single') {                                                             // 'строчка' в ординарных, v = [', ...]
      o = m_symbol_table['(string_literal_single)'];
      a = 'literal';
    } else if (a === 'string_double') {                                                             // "строчка" в двойных кавычках, v = [", ...]
      o = m_symbol_table['(string_literal_double)'];
      a = 'literal';
    } else if (a === 'string_format_start') {                                                             // "строчка" в двойных кавычках, v = [", ...]
      o = m_symbol_table['string_format_start'];
      a = 'literal';
    } else if (a === 'string_format_end') {                                                             // "строчка" в двойных кавычках, v = [", ...]
      o = m_symbol_table['string_format_end'];
      a = 'literal';
    } else if (a === 'string_column') {                                                             // [строчка] в скобочках
      o = m_symbol_table['(string_literal_column)'];
      a = 'literal';
      v = ['[]', v];
    } else if (a === 'number') {
      o = m_symbol_table["(number_literal)"];
      a = 'literal';
    } else if (a === 'LF') {
      o = m_symbol_table['LF'];
    } else {
      makeError(t, 'Unexpected token.');
    }
    m_token = Object.create(o);
    if (o === m_symbol_table.not) m_token.isMethod = t.type === 'member';
    m_token.from = t.from;
    m_token.to = t.to;
    m_token.value = v;
    m_token.arity = a;
    m_token.src = m_source;
    if (a === "operator") {
      m_token.sexpr = m_operator_aliases[v];
    } else {
      m_token.sexpr = v; // by dima
    }
    return m_token;
  };

  const advanceArgument = () => advance(undefined, 'argument');

  const statement = function () {
    var n = m_token, v;

    if (n.std) {
        advance();
        //scope.reserve(n);
        return n.std();
    }
    v = expression(0);
    //if (!v.assignment && v.id !== "(") {
    /*  if (v.id !== "(" && v.id !== "name" && v.id !== "number") {
        console.log(v);
        v.error("Bad expression statement.");
    }*/
    //advance(';');
    return v;
  };

  const statements = function () {
    const program = [];                                                                             // collect statements here
    let thereWasSeparatorBefore = true;                                                             // Был ли разделитель операторов

    while (true) {
      if (m_token.id === "(end)") {
        break;
      } else if (m_token.value === ';' || m_token.value === '\n') {                                                           // skip optional ;
        thereWasSeparatorBefore = true;
        advance();
        continue;
      }
      if (!thereWasSeparatorBefore) {
        makeError(m_token, "Statement separator expected (';' or newline).");
      }

      const s = statement();
      if (s) {
        program.push(s);
        thereWasSeparatorBefore = false;
      }
    }

    return (
        program.length === 0 ?
          null :
        program.length === 1 ?
          program[0] :
          {sexpr: ['begin', ...program.map(el => el.sexpr)]});
  };



  function addMetaForSexpr (left) {
    if (!options.debug || !isArray(left.sexpr)) {
      return;
    }
    // Добавить в AST информацию об исходной строке
    /** @type {ASTMeta} */
    const meta = {
      source: left.src,
      position: left.namePosition === undefined ? [left.from, left.to] : [...left.namePosition],
      keyPosition: left.namePosition === undefined ? [left.from, left.to] : left.namePosition,
      argsPositions: [],
    };

    if (options.sourceMeta !== undefined) {
      meta.outerMeta = options.sourceMeta;
    }

    if (left.closurePosition !== undefined) {
      meta.keyClosurePosition = left.closurePosition;
      if (meta.keyClosurePosition[0] < meta.position[0]) {
        meta.position[0] = meta.keyClosurePosition[0];
      }
      if (meta.keyClosurePosition[1] > meta.position[1]) {
        meta.position[1] = meta.keyClosurePosition[1];
      }
    }

    const isChain = CHAIN_OPERATORS.includes(left.value);
    const args = isChain ? [left.second]
                : isArray(left.sexpr) && left.sexpr[0] === "()" && left.sexpr.length === 1 ? []
                : isArray(left.second) ? left.second // Функция, у которой first - токен имени, а second - аргументы
                : isHash(left.second) ? [left.first, left.second] // Бинарный оператор
                : isArray(left.first) ? left.first  // Оператор типа (), {}, []
                : isHash(left.first) ? [left.first] // Унарный оператор
                : [];

    if (isChain) {
      meta.multiplePosition = [meta.keyPosition];
      let tok = left.first;
      while (tok.value === left.value) {
        args.unshift(tok.second);
        meta.multiplePosition.unshift(tok.sexpr.meta.keyPosition)
        tok = tok.first;
      }
      args.unshift(tok);
    }

    if (isArray(args)) {
      for (const arg of args) {
        let from = arg.from, to = arg.to;
        if (isArray(arg.sexpr) && arg.sexpr.meta !== undefined) {
          from = arg.sexpr.meta.position[0];
          to = arg.sexpr.meta.position[1];
        }
        meta.argsPositions.push([from, to]);
        if (from < meta.position[0]) {
          meta.position[0] = from;
        }
        if (to > meta.position[1]) {
          meta.position[1] = to;
        }
      }
    }

    left.sexpr.meta = meta;
  }



  const expression = function (rbp) {
    let t = m_token;
    advance();
    while (t.arity === 'LF') {
      t = m_token;
      advance();
    }
    let left = t.nud();
    while (rbp < m_token.lbp) {
      t = m_token;
      if (t.id === '(') advanceArgument(); else advance();
      addMetaForSexpr(left);
      left = t.led(left);
    }

    addMetaForSexpr(left);

    return left;
  };

  const original_symbol = {
    // The caret line under a token for error messages (crs), made only when an error reads it:
    // made for every token as it was read, it cost the length of the source per token, and a long
    // expression parsed in quadratic time. Symbols of the grammar have no source and no caret line.
    get crs() {
      if (typeof this.src !== "string") return undefined;
      return this.src.split('').map((c, i) => i >= this.from && i < this.to ? "^" : c === "\n" ? "--" : "-").join("");
    },
    nud: function () {
      makeError(this, "Undefined.");
    },
    led: function (left) {
      makeError(this, "Missing operator.");
    }
  };

  const symbol = function (id, bp) {
    let s = m_symbol_table[id];
    bp = bp || 0;
    if (s) {
      if (bp >= s.lbp) {
        s.lbp = bp;
      }
    } else {
      s = Object.create(original_symbol);
      s.id = s.value = id;
      s.lbp = bp;
      m_symbol_table[id] = s;
    }
    operator_alias(id, id);
    return s;
  };

  const LIFT_OPERATORS = '+';

  var infix = function (id, bp, led) {
    var s = symbol(id, bp);
    s.led = led || function (left) {
      this.first = left;
      var right = expression(bp);
      this.second = right;
      this.arity = 'binary';
      if (LIFT_OPERATORS.includes(this.sexpr) && left.arity === 'binary' && left.sexpr[0] === this.sexpr) {
        // Соединяет a + b + c, которые здесь соберутся в left=[+ a b], right=c
        // в единую [+ a b c]
        // The left operand's list was made for it alone, so it grows in place: a copy per term
        // made a long sum quadratic.
        left.sexpr.push(right.sexpr);
        this.sexpr = left.sexpr;
        // Тут, может быть, надо поправить позиции исходников
      } else {
        this.sexpr = [this.sexpr, left.sexpr, right.sexpr];
      }
      return this;
    };
    return s;
  };

  // infix operators are left associative.
  // We can also make right associative operators, such as short-circuiting logical operators,
  // by reducing the right binding power.
  var infixr = function (id, bp, led) {
    var s = symbol(id, bp);
    s.led = led || function (left) {
      this.first = left;
      var right = expression(bp - 1);
      this.second = right;
      this.arity = "binary";
      this.sexpr = [this.sexpr, left.sexpr, right.sexpr];
      return this;
    };
    return s;
  };

  var prefix = function (id, nud, bp = 70) {
    var s = symbol(id);
    s.nud = nud || function () {
      // scope.reserve(this);
      var expr = expression(bp);
      this.first = expr;
      this.arity = "unary";
      this.sexpr = [this.sexpr, expr.sexpr];
      return this;
    };
    return s;
  };

  var stmt = function (s, f) {
    var x = symbol(s);
    x.std = f;
    return x;
  };

  symbol("(end)");
  symbol("(name)");
  symbol("(null)");
  symbol(':');
  symbol(';');
  symbol('LF');
  symbol(")");
  symbol("]");
  symbol("}");

  symbol("true").nud = function () { this.sexpr = true; return this; };
  symbol("false").nud = function () { this.sexpr = false; return this; };
  symbol("null").nud = function () { this.sexpr = null; return this; };

  // allow to skip values in function calls....
  symbol(",");

  symbol('(string_literal_single)').nud = function() {
    this.first = "'";
    this.arity = "unary";
    this.sexpr = Array.isArray(this.sexpr) ? this.sexpr : ["'", this.sexpr];                        // when string is typed D'2020-01-01' then we will have here s-expr
    return this;
  };

  symbol("(string_literal_double)").nud = function() {
    this.first = '"';
    this.arity = "unary";
    this.sexpr = Array.isArray(this.sexpr) ? this.sexpr : ['"', this.sexpr];
    return this;
  };

  symbol("(string_literal_column)").nud = function() {
    this.first = "'";
    this.arity = "unary";
    // this.sexpr = ["[]", this.sexpr];                                                             // It is already S-form
    return this;
  };


  symbol("(number_literal)").nud = itself;

  // [esix]: commented as in conflict with SQL operator ':'
  // infix("?", 20, function (left) {
  //   this.first = left;
  //   this.second = expression(0);
  //   advance(":");
  //   this.third = expression(0);
  //   this.arity = "ternary";
  //   this.sexpr = ["if", this.first.sexpr, this.second.sexpr, this.third.sexpr];
  //   return this;
  // });

  // [esix]: ternary operator with no conflict on ':' operator
  infix('?', 20, function (left) {
    this.first = left;
    this.second = expression(0);
    this.arity = 'binary';
    if (this.second.arity === 'binary' && this.second.value === ':') {
      this.sexpr = ["if", this.first.sexpr, this.second.sexpr[1], this.second.sexpr[2]];
    } else {
      makeError(this.second, "Invalid ternary operator.");
    }
    return this;
  });

  infixr("&&", 35);
  infixr("∧", 35);
  operator_alias("&&", "and");
  operator_alias("∧", "and");

  infixr('||', 30);
  infixr('∨', 30);
  operator_alias('||', 'or');
  operator_alias('∨', 'or');

  infixr('⍱', 30); operator_alias('⍱', 'nor');
  infixr('⍲', 30); operator_alias('⍲', 'nand');

  infixr('⊣', 30); operator_alias('⊣', 'car');
  infixr('⊢', 30); operator_alias('⊢', 'cdr');

  infixr('⍴', 30);

  infixr("and", 35);
  infixr("or", 30);

  // required for SQL logical scope where a in (1,2,3)
  infixr("in", 40);
  infixr("is", 40);

  // for SQL types: '10'::BIGINT
  infixr("::", 90);

  // for SQL as
  infixr(":", 2);

  // Присваивание должно быть весьма высокоприоритетное
  infixr(":=", 20);
  infix("<-", 20);

  // Стрелочка функции f := a => print(a)
  infix("=>", 21);

  infixr('~', 40);
  infixr('!~', 40);

  infixr('=', 40);
  infixr('≠', 40);
  operator_alias('≠', '!='); // from to canonical form;

  infixr('==', 40);
  infixr('===', 40);
  infixr('!==', 40);
  infixr('!=', 40);
  infixr('<', 40);
  infixr('<=', 40);
  infixr('≤', 40);
  operator_alias('≤', '<=');

  infixr(">", 40);
  infixr(">=", 40);
  infixr("≥", 40);
  operator_alias("≥",">=");
  infixr("<>", 40);
  infixr("@", 40);

  infix("&", 45);
  infix("+", 50);
  infix("-", 50);
  infix("#", 50);

  infix("*", 60);
  infix("/", 60);
  infix("^", 65);

  infix("(", 80, function (left) {
    let a = [];
    this.arity = "binary";
    this.first = left;
    this.value = "(";       // it was '(' by dima
    this.second = a;

    // dima support for missed function arguments...
    // Newlines inside an argument list are whitespace, not statement separators,
    // so skip any LF tokens before looking at the first arg / closer.
    while (m_token.id === 'LF') advance();
    if (m_token.id !== ")") {

      new_expression_scope("lpe");
      // ',' and ';' are both accepted as argument separators. DAX (and Excel/
      // Power BI) uses ';' as the list separator in locales where ',' is the
      // decimal separator (most of Europe, Russia). Inside (...) there is no
      // ambiguity — ';' as a statement terminator never made sense here, it
      // was only ever a parse error.
      const isArgSep = (id) => id === ',' || id === ';';
      while (true) {
        if (isArgSep(m_token.id)) {
          a.push({
            value: null,
            arity: "literal"
          });
          advanceArgument();
        } else if (m_token.id === ')') {
          a.push({
            value: null,
            arity: "literal"
          });
          break;
        } else {
          new_expression_scope("logical");
          const e = expression(0);
          //console.log("LOGICAL????? " + JSON.stringify(e));
          m_expr_scope.pop();
          // var e = statements();
          a.push(e);
          while (m_token.id === 'LF') advance();
          if (!isArgSep(m_token.id)) {
            break;
          }
          advanceArgument();
        }
      }
      m_expr_scope.pop();
    }

    this.sexpr = [this.first.sexpr].concat(a.map(function (el) { return el.sexpr }));
    this.namePosition = [this.first.from, this.first.to];
    this.closurePosition = [m_token.from, m_token.to];
    advance(")");
    return this;
  });


  function lifting(node, op) {
    if (node.value === op) {
      return lifting(node.first, op).concat(lifting(node.second, op));
    } else {
      return [node.sexpr];
    }
  }

  for (const op of CHAIN_OPERATORS) {
    infix(op, 70, function (left) {
      this.first = left;
      // this.second = expression(0);
      this.second = expression(70);
      this.arity = "binary";
      this.value = op;
      this.sexpr = [op].concat(lifting(this, op));
      return this;
    });
  }

  // ~> operator: JS-style member access / method dispatch on the left-hand receiver.
  //   obj ~> name          -> obj.name           (functions returned bound to obj)
  //   obj ~> "name"        -> obj["name"]        (same as above; explicit string form)
  //   obj ~> (expr)        -> obj[EVAL(expr)]    (dynamic — key computed at runtime)
  //   obj ~> name(args)    -> obj.name(args)     (call with this=obj)
  // Compiles to _get_obj_meth_ / _call_obj_meth_ — separate from `.` (thread-first),
  // so existing dot semantics are untouched.
  infix("~>", 70, function (left) {
    this.first = left;
    this.arity = "binary";
    this.value = "~>";

    // Dynamic key:  obj ~> (expr)   — peek so the parens aren't silently erased
    // by the prefix '(' before we can see them.
    if (m_token.id === '(') {
      advance('(');
      const keyExpr = expression(0);
      advance(')');
      this.sexpr = ['_get_obj_meth_', left.sexpr, keyExpr.sexpr];
      return this;
    }

    this.second = expression(70);
    const right = this.second;
    if (right.value === '(') {                                                                       // call form: method(args)
      const [methodName, ...args] = right.sexpr;
      if (typeof methodName !== 'string') {
        makeError(right, "~> right side must be a named method call.");
      }
      this.sexpr = ['_call_obj_meth_', left.sexpr, ['"', methodName], ...args];
    } else if (right.arity === 'name') {                                                             // bare name -> property/bound-method
      this.sexpr = ['_get_obj_meth_', left.sexpr, ['"', right.sexpr]];
    } else if (Array.isArray(right.sexpr) && (right.sexpr[0] === '"' || right.sexpr[0] === "'")) {   // string literal "name"
      this.sexpr = ['_get_obj_meth_', left.sexpr, right.sexpr];
    } else {
      makeError(right, "~> expects a name, a string, (expr), or a method call (e.g. s ~> name, s ~> \"name\", s ~> (key), s ~> name(args)).");
    }
    return this;
  });



  // WARNING HACK FIXME DIMA - добавил чтобы писать order_by(+a)
  // А также замена /table на +table в htSQL
  prefix("+", undefined, 64);

  prefix("!");

  // allow func().not(a)   а также f(a is not null)
  let n = prefix("not", function () {                                                               // it is nud function
    // Word NOT includes comparisons and IN, but stops before AND and OR.
    const emptyCall = m_token.id === '(' && m_tokens[m_token_nr]?.value === ')';
    const expr = expression(this.isMethod || emptyCall ? 70 : 35);
    if (isArray(expr.sexpr) && expr.sexpr[0] === '()') {
      this.arity = 'name';
      this.value = 'not';
      this.sexpr = 'not';
      const e = {
        src: this.src,
        crs: this.crs,
        from: this.from,
        to: this.to,
        closurePosition: expr.closurePosition,
        value: '(',
        arity: 'binary',
        sexpr: ['not'],
        first: this,
      };
      if (expr.sexpr.length > 1) {
        e.second = [{
          from: expr.first[0].from,
          to: expr.first[0].to,
          src: expr.first[0].src,
          value: expr.sexpr[1],
          arity: 'literal',
          sexpr: expr.sexpr[1]
        }]
        e.sexpr.push(expr.sexpr)  // keep () in the parsed AST
        // e.sexpr = e.sexpr.concat(expr.sexpr) // keep () in the parsed AST
      }
      return e;
    }

    // simple operator `not expr`
    this.first = expr;
    this.arity = "unary";
    this.sexpr = [this.sexpr, expr.sexpr];
    return this;
  })

  n.led = function (left) {
    return this
  }; // will be used in logical scope

  prefix("¬");
  operator_alias("!", "not");
  operator_alias("¬", "not");

  prefix("-", undefined, 64);
  prefix("#");
  prefix("@");

  prefix(".",function () {
    var v = expression(70);
    if (v.value !== "(") {
      makeError(v, "Only functions may have dot (.) unary operator.");
    }
    // this.first = v;
    // this.arity = "unary";
    // return this;
    // skip unary dot !!!
    return v;
  });

  prefix("(", function () {
    // Newlines inside parens are whitespace, not statement separators.
    while (m_token.id === 'LF') advance();
    if (m_token.value === ')'){
      // если это просто () две скобки, то возвращаем сразу кусок AST,генерим функцию с именем "()"
      // {"from":3,"to":4,"value":"(","arity":"operator","sexpr":"("}
      this.arity = "binary"
      this.sexpr = ["()"]
      this.first = { from: this.from, to: this.to+1, value: '()', arity: 'name', sexpr: ['()'] }
      this.closurePosition = [m_token.from, m_token.to];
      advance(")");
      return this;
    }

    if (m_expr_scope.tp === "logical") {
      //  В скобках может быть два типа выражений
      //  - выражения:        2 + (3)             (1 + 1)             (1 + (1 + 2))
      //  - тупли:            2 + (3, 4)          (1,)                (,)
      //  попытаемся тут их разделить
      let a = [];
      if (m_token.id === ",") {                                                                     // обрабатываем (,)
        advance(",");
        a.push(undefined);                                                                          // симулируем туплу из двух элементов
        a.push(undefined);
      } else {
        while (true) {
          if (m_token.id === ")") {                                                                 // обрабатываем (1,)
            a.push(undefined);
            break;
          }
          a.push(expression(0));
          while (m_token.id === 'LF') advance();
          if (m_token.id !== ",") {
            break;
          }
          advance(",");
        }
      }
      const closurePosition = [m_token.from, m_token.to];
      advance(")");

      const sexpr = [a.length > 1 ? "tuple" : "()"].concat(a.filter(Boolean).map((el) => el.sexpr));
      const tuple = {
        ...this,
        first: a,
        value: "(",                              // FIXME: why not make it '()' ?? and looks like function `()` call ?
        arity: "unary",
        sexpr: sexpr,
        closurePosition: closurePosition,
      };
      // The copy is a plain object: it keeps the token's caret line as its own, still made when read.
      const token = this;
      Object.defineProperty(tuple, "crs", {get: () => token.crs, enumerable: true, configurable: true});
      return tuple;
    }

    var e = expression(0);
    while (m_token.id === 'LF') advance();
    if ([".", "->"].includes(e.value)) {
      // в скобки взято выражение из цепочки LPE вызовов, нужно запомнить скобки, делаем push "()" в текущий AST
      e = {
        first: e,
        value: "(",
        arity: "binary",
        sexpr: ["()", e.sexpr]
      };
    }
    advance(")");
    return e;
  });

  if (!squareBrackets) {
    prefix("[", function () {
      var a = [];
      // Newlines inside a [...] literal are whitespace, like inside (...).
      while (m_token.id === 'LF') advance();
      if (m_token.id !== "]") {
        while (true) {
          a.push(expression(0));
          // a.push(statements());
          while (m_token.id === 'LF') advance();
          if (m_token.id !== ",") {
            break;
          }
          advance(",");
        }
      }
      this.closurePosition = [m_token.from, m_token.to];
      advance("]");
      this.first = a;
      this.arity = "unary";
      this.sexpr = ["["].concat(a.map((el) => el.sexpr));
      return this;
    });
  }


  symbol("string_format_end");
  prefix("string_format_start", function () {
    const fid = this.sexpr?.[1] ?? 0;
    // Для m_token мы проверяем id, для m_tokens[] type
    const isFLiteral = (token) => ["string_single", "string_double", "(string_literal_double)", "(string_literal_single)"]
      .includes(token.type ?? token.id) && (token.value?.[2] === fid || token.sexpr?.[2] === fid);
    let a = [];
    const strtype = m_token.sexpr[0];
    // Newlines inside a [...] literal are whitespace, like inside (...).
    while (m_token.id === 'LF') advance();
    while (m_token.id !== "string_format_end") {
      if (isFLiteral(m_token)) {
        // Это кусочек не-lpe строки
        const fstringPart = expression(10000);
        fstringPart.sexpr.splice(2, 1);
        a.push(fstringPart);
      } else {
        const nextPartIndex = m_tokens.findIndex((token, idx) => idx >= m_token_nr && (isFLiteral(token) || (token.type === "string_format_end" && token.value === fid)));
        const savedTokens = m_tokens;
        m_tokens = m_tokens.slice(0, nextPartIndex);
        a.push(expression(0));
        m_tokens = savedTokens;
      }
      if (m_token.id === "(end)") {
        advance();
      }
      while (m_token.id === 'LF') advance();
    }
    this.closurePosition = [m_token.from, m_token.to];
    advance("string_format_end");
    this.first = a;
    this.arity = "unary";
    this.sexpr = ["f" + strtype, this.sexpr?.[0]].concat(a.map((el) => el.sexpr));
    return this;
  });

  // DAX-style block:  VAR name = expr  (one or more)  RETURN expr
  // Compiles to ["let*", ["[", ["[", n1, v1], ...], body]
  // Bindings are sequential — each VAR may reference earlier VARs.
  symbol("RETURN").nud = function () {
    makeError(this, "RETURN without preceding VAR.");
  };
  prefix("VAR", function () {
    // m_token is the variable name (we've just consumed VAR)
    const bindings = [];
    while (true) {
      if (m_token.arity !== 'name') {
        makeError(m_token, "Variable name expected after VAR.");
      }
      const name = m_token.value;
      advance();                                                                                     // past name
      if (m_token.value !== '=' && m_token.value !== ':=') {
        makeError(m_token, "Expected '=' or ':=' after VAR " + name + ".");
      }
      advance();                                                                                     // past = or :=
      const value = expression(0);
      bindings.push(['[', name, value.sexpr]);
      while (m_token.value === '\n' || m_token.value === ';') advance(undefined, 'binding');
      if (m_token.value === 'VAR') {
        advance();
        continue;
      }
      if (expressionKeyword(m_token.value) === 'return') {
        m_token.arity = 'operator';
        advance();
        break;
      }
      makeError(m_token, "Expected VAR or RETURN.");
    }
    const body = expression(0);
    this.arity = "binary";
    this.sexpr = ['let*', ['[', ...bindings], body.sexpr];
    return this;
  });

  // Array of form {1, 2, 3}: c, postgres, java, M
  // Special case: {=} is the empty-hash literal (vs {} which is an empty array).
  prefix('{', function () {
    if (m_token.value === '=' && m_tokens[m_token_nr]?.value === '}') {                              // {=}  -> empty hash
      advance();                                                                                     // past =
      advance('}');
      this.arity = "unary";
      this.sexpr = ["hash"];
      return this;
    }
    let a = [];
    if (m_token.id !== '}') {
      while (true) {
        if (m_token.id !== '}') {
          a.push(expression(0));
        }
        // a.push(statements());
        if (m_token.id !== "," && m_token.id !== ";") {
          break;
        }
        advanceArgument();
      }
    }
    this.closurePosition = [m_token.from, m_token.to];
    advance('}');
    this.first = a;
    this.arity = "unary";
    this.sexpr = ["vector"].concat(a.map((el) => el.sexpr));
    return this;
  });

  return function (source, opt) {
    const outer = m_expr_scope;
    try {
      options = opt;
      m_source = source;
      // Continue a top-level expression onto a line starting with an infix operator.
      m_tokens = tokenize(source, {squareBrackets}).filter((token, index, tokens) => {
        if (token.type !== 'LF') return true;
        const next = tokens[index + 1];
        if (next?.type === 'operator') return ['(', '#', '@'].includes(next.value) || !m_symbol_table[next.value]?.lbp;
        if (next?.type !== 'name') return true;
        const word = expressionKeyword(next.value);
        if (!word) return true;
        const after = tokens[index + 2];
        if ((word === 'and' || word === 'or') && after?.value === '(' && after.from === next.to) return true;
        return !m_symbol_table[word]?.lbp || !startsOperand(tokens, index + 2);
      });
      m_token_nr = 0;
      new_expression_scope("logical");
      advance();
      var s = statements();
      // var s = expression(0);
      advance("(end)");
      return s;
    } finally {
      // One parser serves every parse with its options for the life of the process (parserFabric): a parse,
      // finished or failed (including tokenizer errors), leaves neither its expression scope nor its text,
      // tokens, or caller options behind.
      m_expr_scope = outer;
      options = undefined;
      m_source = undefined;
      m_tokens = undefined;
      m_token = undefined;
    }
  };
};


/** @type {Record<string, (src: string, opt: EvalOptions) => any>} */
const parsers = {}


/**
 * Создаёт и кэширует парсер
 * @param {EvalOptions} options
 */
function parserFabric(options) {
  const compileDependentOptions = [
    // Здесь указываются опции, от которых зависит функциональное наполнение парсера
    options.squareBrackets || false,
  ];
  const parserKey = compileDependentOptions.join(":");
  if (parsers[parserKey] === undefined) {
    parsers[parserKey] = make_parse(options);
  }
  return parsers[parserKey];
}



/**
 *
 * @param str
 * @param {EvalOptions} options
 * @returns {*}
 */
export function parse(str, options = {}) {
  try {
    const squareBrackets = options.squareBrackets ?? false;                                         // by default - do not use square brackets (true)
    let parser = parserFabric(options);

    const parseResult = parser(str, options);   // from, to, value, arity, sexpr
    return parseResult.sexpr;

  } catch(err) {
    if (!options.quiet) {
      console.error("Error", err.message);
      console.error("Error", err.stack);
    }
    throw err;
  }
}

export {LPESyntaxError};
