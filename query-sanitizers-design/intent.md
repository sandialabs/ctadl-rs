# Intent: sanitizers in the query step - DO-NOT-MERGE

User: "File a ticket to do a design for sanitizers for ctadl-rs. This will
affect the query step only."

Design a way to declare sanitizers (functions, or argument/return
positions, that make tainted data safe, possibly only for some sink kinds)
and have the query honour them. The change is confined to the query step:
the index is unchanged and computed once, and sanitizers apply when a
query is run, so one index can be queried with and without them.

Things the design should settle (the agent reads the code and proposes;
open questions go to the user):

- How a sanitizer is declared: in the model language (Portcullis
  `.ctadl` query models) next to sources and sinks, its matching (by
  function, argument/return position, access path), and whether it is
  per sink kind / label (e.g. SQL-escape sanitizes SQL sinks, not XSS).
- What the query does at a sanitizer: cut the flow path, or keep it and
  mark it sanitized in SARIF (e.g. a different result kind or a property),
  and how that interacts with the existing result kinds and the query's
  path search (ctadl-ascent/src/query_engine/).
- Whether a sanitizer applies only on the flow path through the call, and
  how it composes with summaries (a sanitizer inside a callee seen only via
  its summary at the call site).
- Any existing pieces to reuse or replace: check main and history for
  sanitizer/barrier/clean notions in the query engine and model language
  (the old query had rule-level features removed in #222, 2d9b4433b).
- Context from the DVWA bench suite: today unmodelled externals act as
  sanitizers by accident (`mysqli_real_escape_string`, `intval`,
  `htmlspecialchars` cut flows because externals "do nothing"); DVWA's
  medium levels show escape functions that are not sufficient for the sink
  (unquoted SQL id). Say how explicit sanitizers relate to that.
- How sanitizers relate to absorbing functions (designed separately, in
  parallel), without designing the latter.
- Tests: tnt fixtures and at least one front-end regression case (e.g. PHP
  or Java) with a sanitized and an unsanitized path to the same sink.
- No `.*` access-path widening (user constraint).

Done when: an approved plan (intent, spec, plan) whose changes all stay in
the query step (query engine, query models, SARIF output, docs); anything
that cannot be done there is a concern for the user.

## Decisions

User, on the spec's seven concerns: "1a 2a 3a 4a 5a 6b yes 7a". That is:
cut only, with a `sanitizer` step property for other kinds as a later
follow-up; a sanitizer acts only where the flow path itself crosses its
call; one sanitizer must cover all of a sink's kinds; a function sanitizer
applies at a virtual call site only when every target is sanitized; grouped
searches, measured; the PHP default propagations for DVWA's accidental
sanitizers are their own ticket (php-default-sanitizer-propagations), filed;
dispatch models that hide a sanitizer are accepted and named.

User, on whether a bodiless callee with a sanitizer still absorbs (the
spec's former concern C1): "a sanitizer is conceptually a model, like a
source, sink, or propagation. So, if a function sanitizes a port, then that
port is no longer absorbing: the client has made a modeling decision and
'absorbing' is there specifically to call out places where no such decision
has been recorded." And, since an absorption is on an argument and a
sanitizer is usually on the return: "any sanitizer should remove all
absorptions". So a bodiless callee with a sanitizer on any port, of any
kind, has no absorptions.

User, on what a sanitizer cuts (the spec's former concern C2): "A sanitizer,
I think, is all about the output of a function. So, when we say 'an argument
is sanitized' we always mean the output of it that is visible at the
caller. It could be the case that there is a sink inside a sanitizing
function. We still want to report flows to that sink, because the boundary
of sanitization is the output of the sanitizing function, not the *body
code* of the sanitizing function." So a crossing is any output of the call
onto the port, including data the callee read from a global.

User, on a saturating taint that crosses a call above a sanitizer port's
access path (the spec's former concern C3), with `esc_body` sanitizing
`return.body`: "the `body` sink should *not* report and the `hdr` sink
should report." And: "'no state grows' is not a good requirement. I think
we may need to add 'except .body' sort of state to the search. I don't know.
For now, don't cut, document". So this work does not cut it and documents
the limit; the wanted behaviour is a later follow-up.

User, on R12's "byte-identical SARIF" (the spec's former concern C4): "a".
A run with no sanitizer head writes today's SARIF but for the one added
notification descriptor, which is in every run's list.

User, on the contract test's fixture (the spec's former concern C5): "a".
The sanitizer contract test gets its own fixture, `tests/c/sanitize.c`;
`labels.c` is left alone.

User, on kinds at a call with several targets (the spec's former concern
C6): "Don't include kinds in sanitizers, this seems way over complicated.
Usually sanitizers just sanitize their inputs, not 'if the input is a
certain kind.' We can add it later if need be". So a sanitizer has no kind
and cuts for every sink. This replaces two earlier decisions above: "one
sanitizer must cover all of a sink's kinds" and "grouped searches,
measured" no longer apply, and the `sanitizer` step property for other
kinds goes with them. The spec keeps the kinds design as a later follow-up.

User, on calls whose model writes past their arguments, such as Android's
intent extras (the spec's former concern C7): "this is really because we
are modeling sanitizers at the function level rather than the data flow
edge level. Ok. Do (b) for now. We can either, later, think about changing
the model so it fakes out a function call or something, or, we can
re-design sanitizers." And: "do (b) and note suggestion 1 for later". So
the run names such a sanitizer rule in a notification, and changing the
extras model to write its rows through the call's argument variables is a
later follow-up.

User, on R17's memory bound (the spec's former concern C8): "a". The
barrier test keeps one bit per graph variable, so the added memory is that
plus O(sanitizer sites), and nothing without a sanitizer site.
