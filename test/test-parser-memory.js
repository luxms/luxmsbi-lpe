var assert = require('assert');
var path = require('path');
var childProcess = require('child_process');
var lpe = require('../dist/lpe');

// One parser serves every parse with its options for the life of the process (parserFabric).
// A long-lived server keeps it for days or weeks: a parse, finished or failed, must leave nothing behind.
describe('Parser memory', function() {
  this.timeout(120000);

  it('keeps no state of a parse once it is done: 200,000 parses grow the heap by less than 2 MB', function() {
    var script = [
      "const lpe = require(" + JSON.stringify(path.join(__dirname, '../dist/lpe')) + ");",
      "const heap = () => { gc(); gc(); return process.memoryUsage().heapUsed; };",
      "for (let i = 0; i < 2000; i++) lpe.parse('a and (b or c) and sum([x]) > ' + i);",
      "const before = heap();",
      "for (let i = 0; i < 200000; i++) lpe.parse('a and (b or c) and sum([x]) > ' + i);",
      "console.log(heap() - before);",
    ].join('\n');
    var run = childProcess.spawnSync(process.execPath, ['--expose-gc', '-e', script], { encoding: 'utf8' });
    assert.strictEqual(run.status, 0, run.stderr);
    var grown = Number(run.stdout.trim());
    // Before: about 10 MB (one expression scope kept per parse, ~55 bytes each).
    assert(grown < 2 * 1024 * 1024, 'the heap grew ' + Math.round(grown / 1024) + ' KB');
  });

  it('releases scope chain, source text, and caller options after errors and nested failures', function() {
    var script = [
      "console.error = () => {};",
      "const lpe = require(" + JSON.stringify(path.join(__dirname, '../dist/lpe')) + ");",
      "const heap = () => { gc(); gc(); return process.memoryUsage().heapUsed; };",
      "for (let i = 0; i < 500; i++) { try { lpe.parse('f(g(h(a and (b or ' + i); } catch (e) {} }",
      // 1. Nested-call parse failures must unwind all pushed expression scopes.
      "const b1 = heap();",
      "for (let i = 0; i < 20000; i++) { try { lpe.parse('f(g(h(a and (b or ' + i); } catch (e) {} }",
      "const nestedErrDelta = heap() - b1;",
      // 2. Tokenizer error must not retain m_source.
      "const b2 = heap();",
      "(() => { try { lpe.parse(\"'\" + 'x'.repeat(4 * 1024 * 1024)); } catch (e) {} })();",
      "const tokErrDelta = heap() - b2;",
      // 3. Caller options object must not stay pinned in the closure.
      "const b3 = heap();",
      "(() => { lpe.parse('a + b', { sourceMeta: { payload: new Array(250000).fill('x') } }); })();",
      "const optsDelta = heap() - b3;",
      "console.log(JSON.stringify({ nestedErrDelta, tokErrDelta, optsDelta }));",
    ].join('\n');
    var run = childProcess.spawnSync(process.execPath, ['--expose-gc', '-e', script], { encoding: 'utf8' });
    assert.strictEqual(run.status, 0, run.stderr);
    var res = JSON.parse(run.stdout.trim());
    // Before: nestedErrDelta ~7.6 MB, tokErrDelta ~4.1 MB, optsDelta ~1.9 MB.
    assert(res.nestedErrDelta < 2 * 1024 * 1024, 'nested errors grew heap by ' + Math.round(res.nestedErrDelta / 1024) + ' KB');
    assert(res.tokErrDelta < 1 * 1024 * 1024, 'tokenizer error retained ' + Math.round(res.tokErrDelta / 1024) + ' KB');
    assert(res.optsDelta < 1 * 1024 * 1024, 'caller options retained ' + Math.round(res.optsDelta / 1024) + ' KB');
  });

  it('parses correctly after failed parses (syntax, nested call, and tokenizer errors)', function() {
    assert.throws(function() { lpe.parse('a and (b or'); });
    assert.throws(function() { lpe.parse('f(g(h(1, 2'); });
    assert.throws(function() { lpe.parse('"unterminated'); });
    assert.deepEqual(lpe.parse('1+2'), ['+', 1, 2]);
    assert.deepEqual(lpe.parse('a and b'), lpe.parse('a and b'));
    assert.deepEqual(lpe.parse('f(a and b, (1, 2))'), ['f', ['and', 'a', 'b'], ['tuple', 1, 2]]);
  });
});
