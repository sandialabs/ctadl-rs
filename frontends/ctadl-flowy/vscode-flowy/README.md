# Flowy for VS Code

Syntax highlighting for Flowy (`.tnt`, `.flowy`), the IR test language described in
`docs/flowy.md`. The grammar, `syntaxes/flowy.tmLanguage.json`, follows the PEG grammar in
`frontends/ctadl-flowy/src/parse.rs`; when that grammar changes, change this one with it.

## Install

The extension is plain JSON, so it needs no build. Either:

- In VS Code, run **Developer: Install Extension from Location...** and pick this directory, or
- install the packaged `flowy.vsix` that the test makes (below), with **Extensions: Install from
  VSIX...**.

## Test

`test/run-in-vm.sh WORK` packages the extension, installs it into a fresh VS Code in a Linux
container, and runs `test/suite.js` there on a virtual display. The test tokenizes
`test/fixture.tnt`, which uses every construct of the grammar, and checks each token's scope;
it also tokenizes every Flowy file in the repo and fails on any text outside a definition, a
definition left open, an invalid escape, or a `//` comment not scoped as one. The run leaves the
`.vsix`, the tokens, and a screenshot of the fixture in `WORK/out`.

```sh
PODMAN_CONNECTION=<connection> frontends/ctadl-flowy/vscode-flowy/test/run-in-vm.sh WORK
```

The container needs the repo and `WORK` at the same paths it has on the host.
