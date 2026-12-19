// The grammar test, run inside VS Code by runTest.js. It tokenizes every Flowy file of the repo
// with the installed extension and checks the scopes VS Code assigns.
const assert = require('assert');
const fs = require('fs');
const path = require('path');
const vscode = require('vscode');

// `[text, n, scope]`: the `n`th token (from 0) of `fixture.tnt` whose text is `text` has `scope`.
const EXPECT = [
  ['//', 0, 'punctuation.definition.comment.flowy'],
  ['var', 0, 'storage.type.var.flowy'],
  ['g', 0, 'variable.other.global.flowy'],
  ['def', 0, 'storage.type.function.flowy'],
  ['callee', 0, 'entity.name.function.flowy'],
  ['a', 0, 'variable.parameter.flowy'],
  ['copied', 0, 'storage.modifier.flowy'],
  ['shared_fields', 0, 'storage.modifier.flowy'],
  ['shared', 0, 'storage.modifier.flowy'],
  ['1', 0, 'constant.numeric.integer.flowy'],
  ['where', 0, 'keyword.other.where.flowy'],
  ['summaries', 0, 'keyword.other.summaries.flowy'],
  ['return', 0, 'variable.language.return.flowy'],
  ['<-', 0, 'keyword.operator.flow.flowy'],
  ['f', 0, 'variable.other.property.flowy'],
  ['</-', 0, 'keyword.operator.flow.flowy'],
  ['#value', 0, 'variable.language.value.flowy'],
  ['return', 1, 'variable.language.return.flowy'],
  ['deref', 0, 'variable.language.deref.flowy'],
  ['<-*', 0, 'keyword.operator.flow.flowy'],
  ['8', 0, 'constant.numeric.integer.flowy'],
  ['</-*', 0, 'keyword.operator.flow.flowy'],
  ['entry', 0, 'entity.name.label.flowy'],
  ['r', 0, 'variable.other.flowy'],
  ['=', 0, 'keyword.operator.assignment.flowy'],
  ['return', 2, 'keyword.control.return.flowy'],
  ['main', 0, 'entity.name.function.flowy'],
  ['start', 0, 'entity.name.label.flowy'],
  ['source', 0, 'support.function.builtin.flowy'],
  ['#value', 1, 'variable.language.value.flowy'],
  ['value', 0, 'keyword.other.value.flowy'],
  ['ptr', 0, 'keyword.other.ptr.flowy'],
  ['callee', 1, 'entity.name.function.flowy'],
  ['callee', 2, 'entity.name.function.call.flowy'],
  ['\\"', 0, 'constant.character.escape.flowy'],
  ['\\u00e9', 0, 'constant.character.escape.flowy'],
  ['42', 0, 'constant.numeric.integer.flowy'],
  ['-7', 0, 'constant.numeric.integer.flowy'],
  ['16', 0, 'constant.numeric.integer.flowy'],
  ['deref', 1, 'variable.language.deref.flowy'],
  ['Lp/C;->f:J', 0, 'string.quoted.double.flowy'],
  ['sink', 0, 'support.function.builtin.flowy'],
  ['goto', 0, 'keyword.control.goto.flowy'],
  ['start', 1, 'entity.name.label.flowy'],
  ['done', 0, 'entity.name.label.flowy'],
  ['done', 1, 'entity.name.label.flowy'],
  ['return', 3, 'keyword.control.return.flowy'],
];

function flowyFiles(dir) {
  return fs.readdirSync(dir, { withFileTypes: true }).flatMap((e) => {
    const p = path.join(dir, e.name);
    if (e.isDirectory()) return flowyFiles(p);
    return /\.(tnt|flowy)$/.test(e.name) ? [p] : [];
  });
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

exports.run = async function run() {
  const repo = process.env.FLOWY_REPO;
  const out = process.env.FLOWY_OUT;
  assert(vscode.extensions.getExtension('ctadl.flowy'), 'the flowy extension is not installed');

  const fixture = path.join(__dirname, 'fixture.tnt');
  const files = [
    fixture,
    ...flowyFiles(path.join(repo, 'ctadl-ascent/tests/tnt')),
    ...flowyFiles(path.join(repo, 'frontends/ctadl-flowy/tests/semantics')),
  ];
  const failures = [];
  const unscoped = {};
  const dump = {};
  for (const file of files) {
    const at = path.relative(repo, file);
    const uri = vscode.Uri.file(file);
    const doc = await vscode.workspace.openTextDocument(uri);
    if (doc.languageId !== 'flowy') failures.push(`${at}: language is ${doc.languageId}`);
    const tokens = await vscode.commands.executeCommand('_workbench.captureSyntaxTokens', uri);
    dump[at] = tokens.map((t) => [t.c, t.t]);
    for (const { c, t } of tokens) {
      const text = c.trim();
      if (t.includes('invalid')) failures.push(`${at}: ${JSON.stringify(c)} is ${t}`);
      // Anything outside a definition is a region that did not close or text nothing matched.
      if (t === 'source.flowy' && text) failures.push(`${at}: ${JSON.stringify(c)} is outside any definition`);
      // A `def` inside another definition means the one before it never closed.
      if (t.includes('storage.type.function.flowy') && t !== 'source.flowy meta.function.flowy storage.type.function.flowy') {
        failures.push(`${at}: a def is nested: ${t}`);
      }
      if (c.includes('//') && !/\b(comment|string)\b/.test(t)) failures.push(`${at}: ${JSON.stringify(c)} is not a comment: ${t}`);
      // Text with no scope of its own, counted for the report.
      if (text && /meta\.(block|function|parameters|summaries)\.flowy$/.test(t)) unscoped[text] = (unscoped[text] || 0) + 1;
    }
    if (file === fixture) {
      const seen = {};
      const found = new Map();
      for (const { c, t } of tokens) {
        const text = c.trim();
        const n = (seen[text] = (seen[text] ?? -1) + 1);
        found.set(`${text}#${n}`, t);
      }
      for (const [text, n, scope] of EXPECT) {
        const t = found.get(`${text}#${n}`);
        if (!t || !t.split(' ').includes(scope)) {
          failures.push(`fixture: ${JSON.stringify(text)} #${n} should be ${scope}, is ${t}`);
        }
      }
    }
  }
  fs.writeFileSync(path.join(out, 'tokens.json'), JSON.stringify(dump, null, 1));
  fs.writeFileSync(path.join(out, 'unscoped.json'), JSON.stringify(unscoped, null, 1));
  console.log(`flowy grammar: ${files.length} files tokenized`);

  // Show the fixture for run-in-vm.sh's screenshot.
  await vscode.window.showTextDocument(await vscode.workspace.openTextDocument(fixture));
  await sleep(3000);
  fs.writeFileSync(path.join(out, 'ready'), '');
  await sleep(5000);

  if (failures.length) {
    throw new Error(`${failures.length} failures:\n${failures.slice(0, 50).join('\n')}`);
  }
};
