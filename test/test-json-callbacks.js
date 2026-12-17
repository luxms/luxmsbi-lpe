const assert = require('assert');
const lpe = require('../dist/lpe');
const denied = error => error.code === 'LPE_SECURITY';
const stringify = value => lpe.eval_lpe('invoke(JSON, "stringify", value)', {value});

describe('JSON callback boundaries', () => {
  it('checks implicit callbacks at every visited object', () => {
    for (const toJSON of [lpe.STDLIB.q, lpe.STDLIB.vector]) {
      for (const value of [{toJSON}, {child: {toJSON}}, {toJSON() { return {child: {toJSON}}; }}]) {
        assert.throws(() => stringify(value), denied);
      }
    }
  });

  it('does not invoke property accessors while serializing', () => {
    let reads = 0;
    for (const key of ['toJSON', 'answer']) {
      const value = Object.defineProperty({}, key, {enumerable:true, get() { reads++; return 42; }});
      assert.throws(() => stringify(value), denied);
    }
    assert.strictEqual(reads, 0);
  });

  it('calls ordinary toJSON and replacer callbacks once with their receivers', () => {
    const calls = [];
    const value = {answer: 42, toJSON(key) { calls.push(['toJSON', key, this === value]); return {answer:this.answer}; }};
    function replacer(key, item) { calls.push(['replacer', key, this[key] === item]); return item; }
    assert.strictEqual(lpe.eval_lpe('invoke(JSON,"stringify",value,replacer)', {value,replacer}), '{"answer":42}');
    assert.deepStrictEqual(calls, [['toJSON','',true], ['replacer','',false], ['replacer','answer',true]]);
  });

  it('preserves standard data formatting and filtering', () => {
    const value = {b:[1,undefined,NaN],a:new Date('2024-01-01T00:00:00Z'),hidden:undefined,callback:()=>42};
    for (const [replacer,space] of [[null,undefined], [null,2], [['a','b'], '--'], [['b','a','b'],20]]) {
      assert.strictEqual(lpe.eval_lpe('invoke(JSON,"stringify",value,replacer,space)', {value,replacer,space}), JSON.stringify(value,replacer,space));
    }
    assert.strictEqual(stringify(JSON.parse('{"__proto__":1,"constructor":2}')), '{"__proto__":1,"constructor":2}');
    assert.strictEqual(stringify(JSON), '{}');
    assert.strictEqual(stringify(undefined), undefined);
    assert.strictEqual(stringify(()=>42), undefined);
  });

  it('retains parsed values, reviver deletion, and numeric boundaries', () => {
    const source = '{"a":1,"b":[2,3],"zero":-0}';
    const reviver = (key,value) => key === 'a' ? undefined : value;
    assert.deepStrictEqual(lpe.eval_lpe('invoke(JSON,"parse",source,reviver)', {source,reviver}), JSON.parse(source,reviver));
    assert.strictEqual(lpe.eval_lpe('invoke(JSON,"parse","1e400")'), Infinity);
  });

  it('rejects circular data and permits repeated sibling references', () => {
    const value = {answer:42};
    assert.strictEqual(stringify([value,value]), '[{"answer":42},{"answer":42}]');
    value.self = value;
    assert.throws(() => stringify(value), TypeError);
  });

  it('reads replacer lists as data and preserves their property order', () => {
    const value = {'2': 'two', '1': 'one', a: 42};
    const replacer = ['2', '1', 'a'];
    replacer.map = () => { throw new Error('not a method call'); };
    assert.strictEqual(lpe.eval_lpe('invoke(JSON,"stringify",value,replacer)', {value,replacer}), '{"2":"two","1":"one","a":42}');
    let reads = 0;
    Object.defineProperty(replacer, 0, {get() { reads++; return 'a'; }});
    assert.throws(() => lpe.eval_lpe('invoke(JSON,"stringify",value,replacer)', {value,replacer}), denied);
    assert.strictEqual(reads, 0);
  });

  it('captures array length before replacer callbacks shrink or grow it', () => {
    for (const mutate of [array => { array.length = 1; }, array => { array.push(4); }]) {
      const run = serialize => {
        const value = [1, 2, 3];
        const calls = [];
        function replacer(key, item) {
          calls.push(key);
          if (key === '0') mutate(this);
          return item;
        }
        return {result: serialize(value, replacer), calls};
      };
      assert.deepStrictEqual(run((value, replacer) =>
        lpe.eval_lpe('invoke(JSON,"stringify",value,replacer)', {value, replacer})), run(JSON.stringify));
    }
  });

  it('rejects boxed BigInt unless a callback replaces it first', () => {
    const boxed = Object(1n);
    for (const value of [boxed, {n: boxed}, [boxed]]) {
      assert.throws(() => stringify(value), TypeError);
      const replacer = (key, item) => item === boxed ? '1' : item;
      assert.strictEqual(lpe.eval_lpe('invoke(JSON,"stringify",value,replacer)', {value, replacer}),
        JSON.stringify(value, replacer));
    }
    boxed.toJSON = () => '1';
    assert.strictEqual(stringify({n: boxed}), '{"n":"1"}');
    assert.strictEqual(stringify({[Symbol.toStringTag]: 'BigInt', answer: 42}), '{"answer":42}');
  });

  it('calls an ordinary function own toJSON once with the original receiver and key', () => {
    const calls = [];
    function value() {}
    value.toJSON = function (key) {
      calls.push([key, this === value]);
      return {answer: 42};
    };
    assert.strictEqual(stringify(value), '{"answer":42}');
    assert.strictEqual(stringify({child: value}), '{"child":{"answer":42}}');
    assert.strictEqual(stringify([value]), '[{"answer":42}]');
    assert.deepStrictEqual(calls, [['', true], ['child', true], ['0', true]]);
    assert.throws(() => lpe.eval_lpe('get_in(value,"toJSON")', {value}), denied);
  });

  it('guards callable toJSON callbacks and never invokes their accessors', () => {
    function value() {}
    for (const toJSON of [lpe.STDLIB.q, lpe.eval_lpe('()=>42', {}, {unsafe: true})]) {
      value.toJSON = toJSON;
      assert.throws(() => stringify(value), denied);
    }
    let reads = 0;
    Object.defineProperty(value, 'toJSON', {get() { reads++; return () => 42; }});
    assert.throws(() => stringify(value), denied);
    assert.strictEqual(reads, 0);
  });

  it('rejects inherited application toJSON methods in safe mode', () => {
    let calls = 0;
    class Row {
      constructor() { this.answer = 42; }
      toJSON() { calls++; return {value: this.answer}; }
    }
    for (const value of [new Row(), {child: new Row()}]) {
      assert.throws(() => stringify(value), denied);
    }
    function callable() {}
    Object.setPrototypeOf(callable, {toJSON() { calls++; return 42; }});
    assert.throws(() => stringify(callable), denied);
    assert.strictEqual(calls, 0);
    const value = new Row();
    assert.strictEqual(lpe.eval_lpe('invoke(JSON,"stringify",value)', {value}, {unsafe: true}), '{"value":42}');
    assert.strictEqual(calls, 1);
    value.toJSON = function () { return {value: this.answer}; };
    assert.strictEqual(stringify(value), '{"value":42}');
  });

  (typeof JSON.rawJSON === 'function' ? it : it.skip)('preserves raw JSON values and replacer behavior', () => {
    const raw = JSON.rawJSON('9007199254740993');
    for (const value of [raw, {n: raw, omitted: 42}, [raw], {rawJSON: '123'}]) {
      for (const replacer of [undefined, ['n'], (key, item) => item]) {
        assert.strictEqual(lpe.eval_lpe('invoke(JSON,"stringify",value,replacer)', {value, replacer}),
          JSON.stringify(value, replacer));
      }
    }
    const value = {n: raw};
    for (const replacer of [
      (key, item) => item === raw ? 'replacement' : item,
      (key, item) => key === 'n' ? JSON.rawJSON('123') : item,
    ]) {
      assert.strictEqual(lpe.eval_lpe('invoke(JSON,"stringify",value,replacer)', {value, replacer}),
        JSON.stringify(value, replacer));
    }
    assert.strictEqual(lpe.eval_lpe('invoke(JSON,"stringify",invoke(JSON,"rawJSON","123"))'), '123');
  });
});
