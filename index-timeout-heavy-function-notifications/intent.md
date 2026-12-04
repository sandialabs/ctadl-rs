# Intent: report heavy functions as SARIF notifications when the index times out

The user's words (2026-12-03):

> If the existing timeout option (I think it's a flag or maybe an env var)
> [is set,] then scan the partial relations (the results on the way to
> fixpoint) and make it possible to add SARIF notifications. In particular,
> I want to be able to notify a user about the situation we observe in
> ticket `in-progress/native-locals-access-path-blowup.md` where one
> function is holding the vast majority of locals; this way, the analysis
> itself can report on heavy functions and users can decide whether to
> rerun with a model to skip that analysis.

Context (from the ticket, not the user's words): the motivating evidence is
the native-locals-access-path-blowup ticket, where one function holds most
of `locals` when native indexing runs away (83% of immich's 601M rows in
three libsqlite3 functions; 98% in nginx's PCRE `match()`; 91-94% in
sqlite3's VDBE loop, where skipping only that body reaches fixpoint in 16 s
at 1.06 GiB). That ticket's own decision is open; this feature must fit with
any of its options.
