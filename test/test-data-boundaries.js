const assert = require('assert');
const lpe = require('../dist/lpe');
const denied = error => error.name === 'LPESecurityError' && error.code === 'LPE_SECURITY';

describe('Data access and binding boundaries', () => {
  for (const key of ['constructor', 'prototype', '__proto__', 'caller', 'callee', 'arguments',
    '__defineGetter__', '__defineSetter__', '__lookupGetter__', '__lookupSetter__']) {
    it(`validates the complete path before changing data: ${key}`, () => {
      for (const source of ['assoc_in(obj, ["new", key], 1)', 'update_in(obj, ["new", key], tick)']) {
        const obj = {};
        let calls = 0;
        assert.throws(() => lpe.eval_lpe(source, {obj, key, tick() { calls++; return 1; }}), denied);
        assert.deepStrictEqual(obj, {});
        assert.strictEqual(calls, 0);
      }
      assert.throws(() => lpe.eval_lpe('get_in(obj, ["missing", key])', {obj: {}, key}), denied);
    });
  }

  it('looks up undefined as a property name when reading data', () => {
    const ctx = {obj: {}, key: undefined};
    assert.strictEqual(lpe.eval_lpe('get(obj, key)', ctx), undefined);
    assert.strictEqual(lpe.eval_lpe('get(obj, undefined, 9)', ctx), 9);
    assert.strictEqual(lpe.eval_lpe('get(obj, missing, 9)', ctx, {resolveString: false}), 9);
    assert.strictEqual(lpe.eval_lpe('get_in(obj, [key, "value"])', ctx), undefined);
    assert.strictEqual(lpe.eval_lpe('containsKey(obj, key)', ctx), false);

    ctx.obj.undefined = undefined;
    assert.strictEqual(lpe.eval_lpe('get(obj, key, 9)', ctx), undefined);
    ctx.obj.undefined = {value: 42};
    assert.strictEqual(lpe.eval_lpe('get_in(obj, key, "value")', ctx), 42);
    assert.strictEqual(lpe.eval_lpe('get_in(obj, [key, "value"])', ctx), 42);
    for (const source of ['get(obj, key, 9)', 'obj.(key)', 'obj ~> (key)', 'property(obj, identity(key))']) {
      assert.strictEqual(lpe.eval_lpe(source, ctx), ctx.obj.undefined, source);
    }
    assert.strictEqual(lpe.eval_lpe('containsKey(obj, key)', ctx), true);
    assert.strictEqual(lpe.eval_lpe('Object ~> hasOwn(obj, key)', ctx), true);
    assert.deepStrictEqual(lpe.eval_lpe('pluck([obj], key)', ctx), [ctx.obj.undefined]);
  });

  it('treats an empty collection used as a computed key as a missing property', () => {
    assert.strictEqual(lpe.eval_lpe('a := {}; b.(a)', {b: {'': 1, undefined: 2}}), undefined);
  });

  it('requires valid keys for updates and method calls', () => {
    const ctx = {obj: {undefined: 42}, key: undefined};
    for (const source of ['set(obj, key, 1)', 'del(obj, key)', 'assoc_in(obj, ["x", key], 1)',
      'property(obj, identity(key), 1)', 'invoke(obj, key)']) {
      assert.throws(() => lpe.eval_lpe(source, ctx), TypeError, source);
    }
    assert.deepStrictEqual(ctx.obj, {undefined: 42});
  });

  for (const key of [true, false, null, {}, [1]]) {
    it(`treats an invalid read key as missing without coercion: ${JSON.stringify(key)}`, () => {
      const obj = {undefined: 1, [String(key)]: 2};
      const ctx = {obj, key};
      for (const source of ['get(obj, key)', 'get_in(obj, [key])', 'obj.(key)', 'obj ~> (key)']) {
        assert.strictEqual(lpe.eval_lpe(source, ctx), undefined, source);
      }
      assert.strictEqual(lpe.eval_lpe('get(obj, key, 9)', ctx), 9);
      assert.strictEqual(lpe.eval_lpe('containsKey(obj, key)', ctx), false);
      assert.strictEqual(lpe.eval_lpe('Object ~> hasOwn(obj, key)', ctx), false);
      assert.deepStrictEqual(lpe.eval_lpe('pluck([obj], key)', ctx), [undefined]);
      assert.throws(() => lpe.eval_lpe('get_in(obj, [key, "constructor"])', ctx), denied);
      assert.throws(() => lpe.eval_lpe('set(obj, key, 1)', ctx), TypeError);
      assert.throws(() => lpe.eval_lpe('del(obj, key)', ctx), TypeError);
      assert.deepStrictEqual(obj, {undefined: 1, [String(key)]: 2});
    });
  }

  it('evaluates a computed path once and keeps it unchanged', () => {
    const path = ['a', 0, 'answer'];
    const obj = {a: [{answer: 42}]};
    let calls = 0;
    assert.strictEqual(lpe.eval_lpe('get_in(obj, path())', {obj, path() { calls++; return path; }}), 42);
    assert.strictEqual(calls, 1);
    assert.deepStrictEqual(path, ['a', 0, 'answer']);
  });

  it('rejects empty update paths before invoking the callback', () => {
    const obj = {answer: 42};
    let calls = 0;
    assert.throws(() => lpe.eval_lpe('assoc_in(obj, [], 1)', {obj}), TypeError);
    assert.throws(() => lpe.eval_lpe('update_in(obj, [], tick)', {obj, tick() { calls++; }}), TypeError);
    assert.deepStrictEqual(obj, {answer: 42});
    assert.strictEqual(calls, 0);
  });

  it('checks parameter bindings when the closure is called', () => {
    let calls = 0;
    const fn = lpe.eval_lpe('fn([constructor], tick())', {tick() { calls++; return 42; }});
    assert.strictEqual(typeof fn, 'function');
    assert.strictEqual(calls, 0);
    assert.throws(() => fn(1), denied);
    assert.strictEqual(calls, 0);
  });
});
