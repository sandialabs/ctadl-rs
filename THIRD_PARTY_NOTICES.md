# Third-party notices

This repository includes third-party software under its own license, listed
below. The rest of the repository is under the license in `LICENSE`.

## ascent_macro 0.8.0

- Upstream: https://github.com/s-arash/ascent (crates.io: `ascent_macro`)
- Location: `third_party/ascent_macro/` (vendored)
- Modified: yes. Two code generation changes are applied to
  `src/ascent_codegen.rs`: the change of
  https://github.com/s-arash/ascent/pull/88, and `run_until`, a run that
  stops at a caller-supplied condition; see
  `third_party/ascent_macro/CTADL.md`.
- License: MIT (copy at `third_party/ascent_macro/LICENSE`)

```
Copyright (c) Individual contributors

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the “Software”), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED “AS IS”, WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
```
