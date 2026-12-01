# Intent: C imports get the native default models

A `-l c` import loads no default models. Defaults are picked by the program's dispatch, and C,
like flowy, has `Dispatch::Unknown`, so `strcpy`, `memcpy`, `realloc` and the rest of
`native-index.ctadl` do nothing for C. The regression suite hides this as the known failure
`C:defaultmodels`.

C imports load `native-index.ctadl`, as pcode imports do, including `realloc`'s model. Flowy
still loads none. Existing C imports pick the defaults up at the next `ctadl index`, without
being imported again. `C:defaultmodels` passes and leaves the known failures.
