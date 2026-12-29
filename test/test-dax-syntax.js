const assert = require('node:assert/strict');
const {parse, deparse, eval_lpe, makeSF, LPESyntaxError, $VAR$} = require('../dist/lpe');

const options = {squareBrackets: true, quiet: true};

function check(source, expected) {
  const ast = parse(source, options);
  assert.deepStrictEqual(ast, expected, source);
  for (const lint of [false, true]) {
    const printed = deparse(ast, {lint});
    assert.deepStrictEqual(parse(printed, options), expected, printed);
  }
}

describe('LPE expressions shared with DAX', () => {
  it('accepts lowercase, capitalized and uppercase keywords only', () => {
    const bindings = ['let*', ['[', ['[', 'x', 1]], 'x'];
    for (const name of ['var', 'Var', 'VAR']) check(`${name} x = 1 RETURN x`, bindings);
    for (const name of ['return', 'Return', 'RETURN']) check(`VAR x = 1 ${name} x`, bindings);
    for (const name of ['not', 'Not', 'NOT']) check(`${name} x`, ['not', 'x']);
    for (const names of [['in', 'In', 'IN'], ['is', 'Is', 'IS'], ['and', 'And', 'AND'], ['or', 'Or', 'OR']]) {
      for (const name of names) check(`x\n${name} y`, [names[0], 'x', 'y']);
    }
    for (const source of ['vAr x = 1 RETURN x', 'VAR x = 1 rEtUrN x', 'nOt x', 'x iN y', 'x iS y', 'x aNd y', 'x oR y']) {
      assert.throws(() => parse(source, options), LPESyntaxError, source);
    }
    check('vAr(1)\noR(2)\nnOt(3)', ['begin', ['vAr', 1], ['oR', 2], ['nOt', 3]]);
    check('rEtUrN\niN.0', ['begin', 'rEtUrN', ['.', 'iN', 0]]);
  });

  it('keeps boolean aliases and user functions in the caller context', () => {
    check('IF(TRUE(), False, FALSE())', ['IF', ['TRUE'], 'False', ['FALSE']]);
    check('IF(FALSE = TRUE, False, True)', ['IF', ['=', 'FALSE', 'TRUE'], 'False', 'True']);
    check('NOT(5)', ['NOT', 5]);
    check('NOT (5)', ['not', ['()', 5]]);
    check('NOT.0', ['.', 'NOT', 0]);
    check('NOT[Flag]', ['[]', 'Flag', 'NOT']);
    check('x\nAND := 2', ['begin', 'x', [':=', 'AND', 2]]);
    assert.equal(eval_lpe('True := 7; True'), 7);
    assert.equal(eval_lpe('NOT(5)', {NOT: x => x + 1}), 6);
    assert.deepStrictEqual(eval_lpe('[true, True, TRUE, tRuE, false, False, FALSE]',
      {True: 1, TRUE: 2, tRuE: 3, False: 4, FALSE: 5}), [true, 1, 2, 3, false, 4, 5]);
  });

  it('keeps boolean literals distinct from calls resolved by the caller', () => {
    check('f(true, false, true(), false(), null)', ['f', true, false, ['true'], ['false'], null]);
    for (const name of ['true', 'false']) {
      const value = name === 'true';
      assert.equal(parse(deparse(value)), value);
      assert.equal(eval_lpe(name, {[name]: 42}), value);
      assert.equal(eval_lpe(name + '()', {[name]: () => 42}), 42);
      assert.throws(() => eval_lpe(name + '()'), /is not a function/);
    }
  });

  it('supports DAX boolean names and calls through the host resolver', () => {
    const ctx = {
      [$VAR$](_ctx, name, _value, options) {
        if (!options.wantCallable && (name === 'true' || name === 'false')) return undefined;
        if (name === 'true' || name === 'True' || name === 'TRUE') return options.wantCallable ? () => true : true;
        if (name === 'false' || name === 'False' || name === 'FALSE') return options.wantCallable ? () => false : false;
      },
    };
    for (const name of ['true', 'True', 'TRUE', 'false', 'False', 'FALSE']) {
      const value = name.toLowerCase() === 'true';
      check(name + '()', [name]);
      assert.equal(eval_lpe(name, ctx, options), value);
      assert.equal(eval_lpe(name + '()', ctx, options), value);
    }
  });

  it('reserves var for bindings but permits calls, named arguments and members', () => {
    for (const name of ['VAR', 'Var', 'var']) {
      for (const source of [
        name, `${name} := 42`, `x := ${name}\n#1`, `VAR ${name} = 1 RETURN 2`, `${name} => 1`,
        `(${name} = 1)`, `x; ${name} = 1`, `(x, ${name} = 1)`,
      ]) {
        for (const squareBrackets of [true, false]) {
          assert.throws(() => parse(source, {quiet: true, squareBrackets}), LPESyntaxError, source);
        }
      }
      check(`obj.${name}`, ['.', 'obj', name]);
      check(`{${name}=1}`, ['vector', ['=', name, 1]]);
      check(`f(${name}=1, ${name}=2; ${name}=3)`, ['f', ['=', name, 1], ['=', name, 2], ['=', name, 3]]);
    }
    check('var(name)', ['var', 'name']);
    assert.equal(eval_lpe('vAr := 42; vAr'), 42);
  });

  it('expects an operand after word operators and RETURN', () => {
    const ctx = {OR: () => 42, IS: x => x + 1};
    for (const op of ['and', 'AND', '&&']) {
      assert.equal(eval_lpe(`true ${op} OR(1, 2)`, ctx), 42);
      check(`true ${op} NOT[y]`, ['and', true, ['[]', 'y', 'NOT']]);
    }
    for (const word of ['return', 'Return', 'RETURN']) {
      assert.equal(eval_lpe(`VAR x = 1 ${word} IS(x)`, ctx), 2);
      check(`VAR x = 1 ${word} NOT[y]`, ['let*', ['[', ['[', 'x', 1]], ['[]', 'y', 'NOT']]);
    }
    check('false OR AND(1,2)', ['or', false, ['AND', 1, 2]]);
    check('NOT IS(x)', ['not', ['IS', 'x']]);
  });

  it('distinguishes leading-point decimals from member access', () => {
    check('IF([Rate]>=.75, -.5, .2e-1)', ['IF', ['>=', ['[]', 'Rate'], 0.75], ['-', 0.5], 0.02]);
    check('VAR x=.1 RETURN .5+x*.2', ['let*', ['[', ['[', 'x', 0.1]], ['+', 0.5, ['*', 'x', 0.2]]]);
    check('selection.0 + get().1', ['+', ['.', 'selection', 0], ['.', ['get'], 1]]);
    check('a..1', ['..', 'a', 1]);
    assert.equal(eval_lpe('.5+selection.0*.25', {selection: [2]}), 1);
    assert.equal(eval_lpe('[1,2].1'), 2);
    assert.throws(() => parse('.5e-', options), LPESyntaxError);
  });

  it('binds powers before signs and multiplication, after calls and member access', () => {
    check('-2^2', ['-', ['^', 2, 2]]);
    check('3 * +selection.0 ^ f(2)', ['*', 3, ['+', ['^', ['.', 'selection', 0], ['f', 2]]]]);
    check('2^3^2', ['^', ['^', 2, 3], 2]);
    assert.equal(eval_lpe('-2^2'), -4);
    assert.equal(eval_lpe('(-2)^2'), 4);
    assert.equal(eval_lpe('2^-.5'), Math.pow(2, -0.5));
    assert.equal(eval_lpe('2^3^2'), 64);
    assert.equal(eval_lpe('2^(3^2)'), 512);
  });

  it('parses NOT before a bare measure, a qualified field and a call in any argument', () => {
    check('NOT [Flag]', ['not', ['[]', 'Flag']]);
    check('NOT [Flag] AND[Ready]', ['and', ['not', ['[]', 'Flag']], ['[]', 'Ready']]);
    check('Not T[Amount] >= .5 AND [Ready]', ['and', ['not', ['>=', ['[]', 'Amount', 'T'], 0.5]], ['[]', 'Ready']]);
    check('FILTER(T, NOT ISBLANK([Sales]))', ['FILTER', 'T', ['not', ['ISBLANK', ['[]', 'Sales']]]]);
    check('FILTER(T, Not ([x] IN {1}))', ['FILTER', 'T', ['not', ['()', ['in', ['[]', 'x'], ['vector', 1]]]]]);
    check('FILTER(T, not [Color] In {"Red", "Blue"})', ['FILTER', 'T', ['not', ['in', ['[]', 'Color'], ['vector', ['"', 'Red'], ['"', 'Blue']]]]]);
    check('NOT x = 1', ['not', ['=', 'x', 1]]);
    check('!x = 1', ['=', ['not', 'x'], 1]);
    assert.equal(eval_lpe('NOT x IN {1, 2}', {x: 2, in: (x, values) => values.includes(x)}, options), false);
  });

  it('parses NOT before an operator the same way in every argument', () => {
    for (const operand of ['-2 > 0', '+.5 > 0', '!flag', '-[Sales] IN {1, 2}']) {
      const expected = parse('NOT ' + operand, options);
      check(`f(NOT ${operand}, not ${operand}; Not ${operand})`, ['f', expected, expected, expected]);
    }
    assert.deepStrictEqual(eval_lpe('vector(NOT -2 > 0, NOT -2 > 0)', {}, options), [true, true]);
  });

  it('preserves negation in method chains', () => {
    check('x.not() = false', ['=', ['.', 'x', ['not']], false]);
    check('x.not().not()', ['.', 'x', ['not'], ['not']]);
    check('x.not(b + c) + d', ['+', ['.', 'x', ['not', ['()', ['+', 'b', 'c']]]], 'd']);
    assert.equal(eval_lpe('x.not() = false', {x: true}), true);
  });

  it('preserves keyword spelling in keys, members and method calls', () => {
    const obj = {True: 3, var: [4], NOT: () => 5, not: () => 6};
    for (const opts of [{}, options]) {
      assert.equal(eval_lpe('obj.True', {obj}, opts), 3);
      assert.equal(eval_lpe('obj ~> True', {obj}, opts), 3);
      assert.equal(eval_lpe('obj ~> NOT()', {obj}, opts), 5);
      assert.equal(eval_lpe('obj ~> not()', {obj}, opts), 6);
      assert.deepStrictEqual(eval_lpe('{False=42, True={NOT=1}}', {}, opts), {False: 42, True: {NOT: 1}});
    }
    check('obj.NOT()', ['.', 'obj', ['NOT']]);
    check('obj.var.0', ['.', 'obj', 'var', 0]);
    check('obj.Table[id]', ['.', 'obj', ['[]', 'id', 'Table']]);
    check('obj.var\nobj.IN.0', ['begin', ['.', 'obj', 'var'], ['.', 'obj', 'IN', 0]]);
    check('{False=42, True={NOT=1}}', ['vector', ['=', 'False', 42], ['=', 'True', ['vector', ['=', 'NOT', 1]]]]);
    assert.deepStrictEqual(eval_lpe('{true=false, false=true}'), [false, false]);
    assert.deepStrictEqual(eval_lpe('{true=false, null=null}'), [false, true]);
    assert.deepStrictEqual(eval_lpe('{(true=false), null=null}'), [false, true]);
    assert.deepStrictEqual(eval_lpe('{in=1, is=2, VAR=3, RETURN=4}'), {in: 1, is: 2, VAR: 3, RETURN: 4});
  });

  it('preserves VAR and RETURN before a reference, including nested expressions', () => {
    const ast = ['let*', ['[', ['[', 'Tax', 0.2]], ['*', ['[]', 'Sales'], 'Tax']];
    for (const source of ['VAR Tax = .2 RETURN [Sales] * Tax', 'Var Tax = .2\nReturn\n[Sales]\n * Tax', 'var\nTax\n= .2 return [Sales]*Tax']) {
      check(source, ast);
    }
    check('SUMX(T, var Tax = .2 return [Sales] * Tax)', ['SUMX', 'T', ast]);
    for (const word of ['RETURN', 'Return', 'return']) {
      for (const sep of [' ', '\n', ';']) check(`VAR Tax = .2${sep}${word}[Sales] * Tax`, ast);
      check(`VAR x = 1 RETURN ${word}[Sales]`, ['let*', ['[', ['[', 'x', 1]], ['[]', 'Sales', word]]);
    }
    assert.equal(eval_lpe('VAR Tax = .2 RETURN [Sales] * Tax', {'[]': makeSF(([name]) => ({Sales: 100})[name])}, options), 20);
  });

  it('normalizes only the DT tag and delegates date conversion to the context', () => {
    const context = {'str>DT': value => new Date(value)};
    for (const tag of ['dt', 'Dt', 'dT', 'DT']) {
      check(tag + '"2026-01-01"', ['"', '2026-01-01', 'DT']);
      check(tag + "'2026-01-01T12:30:00'", ["'", '2026-01-01T12:30:00', 'DT']);
      assert.deepStrictEqual(eval_lpe(tag + '"2026-01-01"', context, options), new Date('2026-01-01'));
      assert.deepStrictEqual(eval_lpe(tag + "'2026-01-01'", context, options), new Date('2026-01-01'));
    }
    check('D"2026-01-01"', ['"', '2026-01-01', 'D']);
    assert.equal(eval_lpe('dt"2026-01-01"', {}, options), '2026-01-01');
  });

  it('escapes closing brackets and preserves quoted keyword table names', () => {
    check('[Revenue [USD]]]', ['[]', 'Revenue [USD]']);
    check("'Customer''s Orders'[a]]b]]c]", ['[]', 'a]b]c', "Customer's Orders"]);
    for (const table of ['NOT', 'return', 'In', 'AND', 'or']) {
      check("'" + table + "'[x]", ['[]', 'x', table]);
    }
    assert.throws(() => parse('[missing]]', options), LPESyntaxError);
    assert.deepStrictEqual(parse('[[1]]'), ['[', ['[', 1]]);
  });

  it('continues across newlines around infix operators and keeps statement boundaries', () => {
    check('[Sales] // comment\n\n + [Tax]\n-\n[Discount]', ['-', ['+', ['[]', 'Sales'], ['[]', 'Tax']], ['[]', 'Discount']]);
    check('NOT [Color]\n IN {"red"}\n&& [Qty]\n >= .5\n Or FALSE', ['or', ['and', ['not', ['in', ['[]', 'Color'], ['vector', ['"', 'red']]]], ['>=', ['[]', 'Qty'], 0.5]], 'FALSE']);
    assert.equal(eval_lpe('2\n^ 3\n* 2'), 16);
    assert.deepStrictEqual(parse('a()\nb()\n[1,2]'), ['begin', ['a'], ['b'], ['[', 1, 2]]);
    assert.deepStrictEqual(parse('a();\n-b'), ['begin', ['a'], ['-', 'b']]);
  });

  it('starts a new statement before layout references and logical function calls', () => {
    check('x:=42\n#1', ['begin', [':=', 'x', 42], ['#', 1]]);
    assert.equal(eval_lpe('x:=42\n#1', {'#': id => id}), 1);
    check('a()\n@b', ['begin', ['a'], ['@', 'b']]);
    check('a()\nand(true, false)\nor(false, true)', ['begin', ['a'], ['and', true, false], ['or', false, true]]);
    check('a\nAND (b OR c)', ['and', 'a', ['()', ['or', 'b', 'c']]]);
    check('a\nOR b', ['or', 'a', 'b']);
    for (const name of ['In', 'IS', 'And', 'OR', 'Return']) {
      assert.equal(eval_lpe(`x := ${name}\n#1`, {[name]: 42, '#': id => id}), 1);
    }
    check('a\nAND\nNOT\n[b]', ['and', 'a', ['not', ['[]', 'b']]]);
    check('Var\nx = 1\nReturn\n.5', ['let*', ['[', ['[', 'x', 1]], 0.5]);
  });

  it('gives all conjunctions higher precedence than disjunctions and preserves short-circuiting', () => {
    const ctx = {TRUE: true, True: true, FALSE: false, False: false};
    check('FALSE And True Or TRUE', ['or', ['and', 'FALSE', 'True'], 'TRUE']);
    for (const source of ['false && true || true', 'FALSE And True Or TRUE', 'False ∧ true ∨ TRUE']) {
      assert.equal(eval_lpe(source, ctx, options), true);
    }
    check('a || b && c', ['or', 'a', ['and', 'b', 'c']]);
    check('x && y is not null', ['and', 'x', ['is', 'y', ['not', null]]]);
    check('x IS NOT null AND y', ['and', ['is', 'x', ['not', null]], 'y']);
    assert.equal(eval_lpe('false && (true || true)'), false);
    assert.equal(eval_lpe('false && fail() || true', {fail: () => assert.fail('unexpected call')}), true);
  });
});
