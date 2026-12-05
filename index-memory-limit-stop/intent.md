# Intent: stop the index fixpoint at a memory limit, then report as for a timeout

From the spec of index-timeout-heavy-function-notifications (its concern C6, which the user
answered "File the memory-limit stop as its own ticket"), as the ticket states it:

> Every run that motivated the heavy-function notifications ran out of memory, not time
> (sqlite3, nginx, lua, immich in native-locals-access-path-blowup). A run killed for memory
> leaves nothing, so the timeout scan never reports on it. Add a memory limit to `ctadl index`
> that stops the fixpoint at the same iteration boundary where the time limit is checked
> (using the engine's own footprint reading, `phys_footprint_mb`,
> ctadl-index/src/index_engine/mod.rs:1392 at 61db428d4), saves the partial index, and runs
> the same scan and notifications as a timeout.

The ticket's design brief (not the user's words): build on the approved heavy-function spec
and plan (3af5ed0cb on `fix/index-timeout-heavy-function-notifications`); reuse its
partial-index marking, its CTADL0114/CTADL0115 notifications and its scan; and say what a
memory stop adds: a flag, a reason in the index record and the warning, how close to the limit
a stop lands given the check runs only between iterations, and what happens on Linux.
