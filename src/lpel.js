
// http://javascript.crockford.com/tdop/tdop.html

import { except } from "./lib/exception";

// 2010-02-23

// (c) 2006 Douglas Crockford

// Produce an array of simple token objects from a string.
// A simple token object contains these members:
//      type: 'name', 'string', 'number', 'operator'
//      value: string or number value of the token
//      from: index of first character of the token
//      to: index of the last character + 1

// Comments of the // type are ignored.

// Operators are by default single characters. Multicharacter
// operators can be made by supplying a string of prefix and
// suffix characters.
// characters. For example,
//      '<>+-&', '=>&:'
// will match any of these:
//      <=  >>  >>>  <>  >=  +: -: &: &&: &&


const isDigit = (c) => (c >= '0' && c <= '9');
//const isLetter = (c) => (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z');
// https://stackoverflow.com/questions/9862761/how-to-check-if-character-is-a-letter-in-javascript
//const isLetter = (c) => RegExp(/^\p{L}$/,'u').test(c);
const isLetter = (c) => c.toLowerCase() !== c.toUpperCase();
const isNameStart = (c) => isLetter(c) || c === '_' || c === '$';
const isNamePart = (c) => isNameStart(c) || isDigit(c);

// Only the three keyword spellings are special. Keep other names case-sensitive.
const keywords = new Map();
for (const word of ['var', 'return', 'not', 'and', 'or', 'in', 'is']) {
  keywords.set(word, word);
  keywords.set(word[0].toUpperCase() + word.slice(1), word);
  keywords.set(word.toUpperCase(), word);
}
export const expressionKeyword = name => keywords.get(name);

export function isBareName(name) {
  if (!name.length || !isNameStart(name[0]) || keywords.has(name)) return false;
  for (let i = 1; i < name.length; i++) {
    if (!isNamePart(name[i])) return false;
  }
  return true;
}

/**
 * SINGLE QUOTE '
 * @type {string}
 */
const SQUOT = '\'';
/**
 * DOUBLE QUOTE "
 * @type {string}
 */
const DQUOT = '"';


// Transform a token object into an exception object and throw it.
export function LPESyntaxError(message) {
  this.constructor.prototype.__proto__ = Error.prototype;
  Error.call(this);
  Error.captureStackTrace(this, this.constructor);
  this.name = this.constructor.name;
  this.message = message;
  // this.stack = (new Error()).stack;
}


export function makeError(t, message) {
  t.message = message;

  const errorDescription = JSON.stringify(
      t,
      ['name', 'message', 'src', 'crs', 'from', 'to', 'key', 'value', 'arity', 'first', 'second', 'third', 'fourth'],
      4);

  throw new LPESyntaxError(errorDescription);
}


const PREFIX = '>!+-*&|/%^:.';
const SUFFIX = '=<>&|:.';
export const CHAIN_OPERATORS = ['.', '..', '->', '->>'];

const OPSEQ = [
  "<-", "<=", "<<", "<>",
  "==", "=>", "===",
  "~>", "..",
];

function expectsOperand(tokens, position) {
  const last = tokens[tokens.length - 1];
  const token = last?.type === 'LF' ? tokens[tokens.length - 2] : last;
  if (!token) return true;
  // Only the parser knows whether a word is an operator or a name at a line break.
  if (token.type === 'name') return position !== undefined && token.to !== position && keywords.has(token.value);
  return token.type === 'operator' && ![')', ']', '}'].includes(token.value);
}

const STRFLAGS = [
  "r", "f"
];

let fStringId = 0;


/**
 *
 * @param {string} s
 * @param {{squareBrackets: boolean, fstring: boolean}} options
 * @returns {*[]}
 */
export function tokenize(s, options) {
  if (typeof s !== "string")
    throw `Tokenizer expects "string", encountered "${typeof s}". Value: ${s}`;
  if (!s) return [];                                                                                // If the source string is empty, return nothing.
  if (s.startsWith('lpe:')) s = s.substr(4);
  if (s.startsWith('⚡'))  s = s.substr(1);

  const {squareBrackets} = options;

  let from;                   // The index of the start of the token.
  let i = 0;                  // The index of the current character.
  let length = s.length;
  let n;                      // The number value.
  let str;                    // The string value.
  let result = [];            // An array to hold the results.

  /**
   *
   * @param {'name' | 'member' | 'number' | 'operator' | 'LF' | 'string_double' | 'string_single' | 'string_column' | 'string_format_start' | 'string_format_end' | '(end)'} type
   * @param {*} value
   * @returns {{from, to: number, type, value}}
   */
  const make = (type, value) => ({type, value, from, to: i});                   // Make a token object.


  /**
   * Получить флаги для строки
   * @param {string} prefix
   */
  const extractStringFlags = (prefix) => {
    if (prefix.toUpperCase() === 'DT') return ['DT'];
    const existedFlags = [...STRFLAGS]
    const flags = [...prefix.matchAll(/[A-Z_]+/g)].map(m => m[0]);
    prefix = prefix.replaceAll(/[A-Z_]+/g, '');
    let flag;
    do {
      flag = existedFlags.find(el => prefix.indexOf(el) >= 0);
      if (flag !== undefined) {
        prefix = prefix.replace(flag, '');
        flags.push(flag);
        existedFlags.splice(existedFlags.indexOf(flag), 1);
      }
    } while (flag !== undefined);
    return flags.filter((flag, idx, arr) => flag !== "" && arr.findIndex(f => f === flag) === idx);
  }

  /**
   * When current character is one of opening quote, will proceed until closing qoute
   * @param {Array<string> =} flags Флаги для парсинга строки `STRFLAGS`
   *                        - `r`: Парсить как регулярное выражение: \ не считается символом экранирования
   *                        - `f`: Парсить как форматную строку (при открытии фигурной скобки все внутри считается LPE кодом)
   * @returns {{str: string, type: ("string_double"|"string_single"|"string_column"), tokens: Array<*>, fid: number}}
   */
  const nextString = (flags) => {
    let c = s.charAt(i);
    const startSymbol = c;
    /**
     * Итоговые токены для обычных строк:
     * "string_single" ["'", str, ...flags]
     * Для f строк
     * "string_format_start" [flags, fid]
     * "string_single" ["'", str, fid]
     * ...tokens
     * "string_single" ["'", str, fid]
     * ...tokens
     * "string_single" ["'", str, fid]
     * "string_format_end" undefined
     */
    const fid = ++fStringId;

    /** @type {'string_double' | 'string_single' | 'string_column'}  */
    const type =
        c === DQUOT ? 'string_double' :
        c === SQUOT ? 'string_single' :
                      'string_column';
    /** @type {Array<*>} */
    const tokens = [];
    const closer = c === DQUOT ? DQUOT : c === SQUOT ? SQUOT : ']';
    const plainQuoted = type !== 'string_column' && !flags?.length;
    let str = '';
    i += 1;                                                                                         // use global
    for (;;) {
      c = s.charAt(i);
      if (c < ' ' && !(plainQuoted && (c === '\n' || c === '\r' || c === '\t'))) {
        makeError(make('', str) || make(type, str),
            c === '\n' || c === '\r' || c === '' ?
                "Unterminated string." :
                "Control character in string.");
      }

      if (c === closer) {                                                                         // Look for the closing quote.
        if ((plainQuoted || type === 'string_column') && s.charAt(i + 1) === closer) {
          str += c;
          i += 2;
          continue;
        }
        break;
      }

      if ((type === 'string_single' || type === 'string_double') && c === '\\' && !flags?.includes("r")) {                 // Look for escapement.
        i += 1;
        if (i >= length) {
          makeError(make(type, str), "Unterminated string");
        }
        c = s.charAt(i);
        switch (c) {
          case 'b':
            c = '\b';
            break;
          case 'f':
            c = '\f';
            break;
          case 'n':
            c = '\n';
            break;
          case 'r':
            c = '\r';
            break;
          case 't':
            c = '\t';
            break;
          case 'u':
            if (i >= length) {
              makeError(make(type, str), "Unterminated string");
            }
            c = parseInt(s.substr(i + 1, 4), 16);
            if (!isFinite(c) || c < 0) {
              makeError(make(type, str), "Unterminated string");
            }
            c = String.fromCharCode(c);
            i += 4;
            break;
        }
      }
      if (flags?.includes("f") && c === "{") {
        i += 1;
        if (i >= length) {
          makeError(make(type, str), "Unterminated string");
        }
        c = s.charAt(i);
        if (c !== "{") {
          tokens.push(make(type, [startSymbol, str, fid]));
          tokens.push(...tokenize(s.slice(i), { ...options, fstring: true }).map(el => {
            el.from += i;
            el.to += i;
            return el;
          }));
          const endToken = tokens.pop();
          if (endToken.type !== '(end)') {
            makeError(make(type, str), "Unterminated format string");
          }
          str = "";
          from = i = endToken.to + 1;
          continue;
        }
      }
      str += c;
      i += 1;
    }
    i += 1;
    return {type, str, tokens, fid};
  };

  let c;                                                                                            // The current character.
  let parenDepth = 0;                                                                               // (), [], {} nesting; LFs only emitted at depth 0
  while ((c = s.charAt(i))) {                                                                       // Loop through this text, one character at a time.
    from = i;

    if (c === '\n') {
      i++;
      const previous = result[result.length - 1];
      if (parenDepth === 0 && previous?.type !== 'LF' && !expectsOperand(result)) {
        result.push(make('LF', c));
      }

    } else if (c <= ' ') {                                                                          // Ignore whitespace.
      i += 1;
      c = s.charAt(i);

    } else if (isNameStart(c)) {
      let name = c;
      i += 1;
      for (; ;) {
        c = s.charAt(i);
        if (isNamePart(c)) {
          name += c;
          i += 1;
        } else {
          break;
        }
      }

      // Handle typed (D'2020-01-01') strings here because there MUST NOT be space between element and
      // We handle only ' and " string, because xxx[...] are handled differently, ALLOWING space
      if (c === SQUOT || c === DQUOT) {
        const flags = extractStringFlags(name);
        const visibleFlags = flags.filter((flag) => !["r", "f"].includes(flag));
        const isFString = flags.includes("f");
        const { str, type, tokens, fid } = nextString(flags);
        if (isFString) {
          result.push(make("string_format_start", [visibleFlags, fid]));
        }
        result.push(...tokens);
        result.push(make(type, [c, str, ...(isFString ? [fid] : visibleFlags)]));                                                    // set the value [', str, strType]
        if (isFString) {
          result.push(make("string_format_end", fid));
        }
      } else {
        // A member ends an operand even if its name is a keyword, e.g. obj.var.0.
        const prev = result[result.length - 1];
        const member = prev?.type === 'operator' && (prev.value === '~>' || CHAIN_OPERATORS.includes(prev.value));
        result.push(make(member ? 'member' : 'name', name));
      }

      // A leading dot starts a fraction only where an operand is expected.
      // After a value it still selects a member, as in selection.0 or f().1.
    } else if (isDigit(c) || (c === '.' && isDigit(s.charAt(i + 1)) && expectsOperand(result, i))) {
      str = '';
      while (isDigit(c)) {
        str += c;
        c = s.charAt(++i);
      }

      // Look for a decimal fraction part.

      if (c === '.') {
        i += 1;
        str += c;
        for (; ;) {
          c = s.charAt(i);
          if (c < '0' || c > '9') {
            break;
          }
          i += 1;
          str += c;
        }
      }

      // Look for an exponent part.
      if (c === 'e' || c === 'E') {
        i += 1;
        str += c;
        c = s.charAt(i);
        if (c === '-' || c === '+') {
          i += 1;
          str += c;
          c = s.charAt(i);
        }
        if (c < '0' || c > '9') {
          makeError(make('number', str), "Bad exponent");
        }
        do {
          i += 1;
          str += c;
          c = s.charAt(i);
        } while (c >= '0' && c <= '9');
      }

      // Make sure the next character is not a letter.

      if (c >= 'a' && c <= 'z') {
        str += c;
        i += 1;
        makeError(make('number', str), "Bad number");
      }

      // Don't convert the string value to a number. If it is finite, then it is a good token.
      // result.push(make('number', parseFloat(str)));
      // result.push(make('number', str));

      n = +str;
      if (isFinite(n)) {
        result.push(make('number', n));
      } else {
        makeError(make('number', str), "Bad number");
      }

    } else if (c === SQUOT || c === DQUOT) {                                                        // 'string', "string",
      const { type, str } = nextString();
      result.push(make(type, [c, str]));

    } else if (squareBrackets && c === '[') {                                                       //  [string]
      const { type, str } = nextString();
      result.push(make(type, str));

    } else if (c === '/' && s.charAt(i + 1) === '/') {                                              // // line comment
      i += 1;
      for (; ;) {
        c = s.charAt(i);
        if (c === '\n' || c === '\r' || c === '') {
          break;
        }
        i += 1;
      }

    } else if (c === '/' && s.charAt(i + 1) === '*') {                                              // /* block comment */ (DAX/JS-style)
      i += 2;
      while (i < length) {
        if (s.charAt(i) === '*' && s.charAt(i + 1) === '/') {
          i += 2;
          break;
        }
        i += 1;
      }
      // Unterminated comment runs to end-of-input — same forgiving behavior as //.

    } else if (c === '-' && s.charAt(i + 1) === '-' && (i === 0 || s.charAt(i - 1) <= ' ')) {       // -- line comment (DAX/SQL-style)
      // Only treat -- as a comment when preceded by whitespace or at start of input,
      // so existing LPE arithmetic like `1--2` (= 1 - -2 = 3) keeps working.
      i += 2;
      for (; ;) {
        c = s.charAt(i);
        if (c === '\n' || c === '\r' || c === '') {
          break;
        }
        i += 1;
      }

    } else if (OPSEQ.some((op) => op === s.slice(i, i + op.length))) {
      // Многосимвольные операторы
      const ops = OPSEQ.filter((op) => op === s.slice(i, i + op.length)).sort((a, b) => b.length - a.length);
      const nextOp = ops[0];
      str = nextOp;
      i += nextOp.length;
      result.push(make('operator', str));

    } else if (PREFIX.indexOf(c) >= 0) {                                                            // combining
      str = c;
      i += 1;
      while (true) {
        c = s.charAt(i);
        if (i >= length || SUFFIX.indexOf(c) < 0) {
          break;
        }
        // Keep the decimal point out of the operator in e.g. >=.5 and -.5.
        if (c === '.' && isDigit(s.charAt(i + 1))) break;
        str += c;
        i += 1;
      }
      result.push(make('operator', str));

    } else if (c === "}" && parenDepth <= 0 && options.fstring) {
      result.push(make("(end)", undefined));
      break;

   // single-character operator
    } else {
      if (c === '(' || c === '[' || c === '{') parenDepth++;
      else if (c === ')' || c === ']' || c === '}') parenDepth = Math.max(0, parenDepth - 1);
      i += 1;
      result.push(make('operator', c));
      c = s.charAt(i);
    }
  }



  return result;
}

export default tokenize;
