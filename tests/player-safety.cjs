// Synthetic diagnostic markers only. No provider data or real credentials.
const fs = require('node:fs');
const assert = require('node:assert/strict');
const ts = require('typescript');
const source = fs.readFileSync(require.resolve('../src/app/error-redaction.ts'), 'utf8');
const compiled = ts.transpileModule(source, { compilerOptions: { module: ts.ModuleKind.CommonJS } }).outputText;
const exportsObject = {};
new Function('exports', compiled)(exportsObject);
const { redactError } = exportsObject;
for (const input of [
  'https://example.invalid/PRIVATE_PATH?key=PRIVATE_QUERY',
  'https%3A%2F%2Fexample.invalid%2FPRIVATE_ENCODED',
  'username=PRIVATE_USER, password=PRIVATE_PASSWORD',
  'Authorization: Bearer PRIVATE_TOKEN',
  'Cookie: PRIVATE_COOKIE',
]) {
  assert(!redactError(input).includes('PRIVATE_'));
}
assert.equal(redactError('TVCON_PLAYER:NETWORK_FAILED'), 'TVCON_PLAYER:NETWORK_FAILED');
assert.equal(redactError(new Error('https://example.invalid/PRIVATE_PATH')), 'Error: [URL REDACTED]');
console.log('7 frontend diagnostic safety checks passed');
