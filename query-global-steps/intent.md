# Intent: a read or write of a global is a step of a flow path - DO-NOT-MERGE

User (on php-global-source-step): "Globals need to be brought in line
in the query to be first-class steps, like call sites are. Query
requires that each flow path take at least one "step"; this ticket is
to make "read or write to a global" a step in the same way a call site
currently is."

User constraint: "We are not doing any .* access path. It always blows
up."

Scope (decided while planning): this is about the ends of a flow path.
Sources and sinks are either call sites or globals. A move through a
global is a step of the query's "at least one step" rule, as a call is,
so a source and a sink on one global are connected by a read and a
write. In the code flow, a global source opens with a `source` step
where a function first takes the taint out of the global, and a global
sink closes with a `sink` step where a function last puts it in; that
step has a line only when it happens at a call. A move through a global
in the middle of a flow path writes no step, as now. Writing those
moves, and giving global reads and writes lines (an index change), is
deferred until the count of endpoint steps with no line says it is
worth it.
