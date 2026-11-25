# tree-sitter-portcullis

A tree-sitter grammar for Portcullis, the ctadl model language (`.ctadl`), ported from the peg
grammar in `../src/models/portcullis/parse.rs`. It accepts the same language, with node names that
follow the peg rules; see the header of `grammar.js` for the details. Nothing in the workspace
builds or uses it; it exists for editor syntax highlighting (`queries/highlights.scm`).

`src/` is generated. After editing `grammar.js`, regenerate and check the model files, and
`query-examples.ctadl`, which holds each form of the `query` statement:

```sh
nix shell nixpkgs#tree-sitter -c tree-sitter generate
nix shell nixpkgs#tree-sitter -c tree-sitter parse -q --stat ../src/models/defaults/*.ctadl ../tests/tnt/*.models.ctadl query-examples.ctadl
```

`tree-sitter parse -q` can miss an `ERROR` node that error recovery tucked inside an otherwise
complete tree; grep the full tree output for `(ERROR` or `(MISSING` when it matters.
