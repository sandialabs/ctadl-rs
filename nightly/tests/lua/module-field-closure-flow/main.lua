-- A local alias to a module field that holds a closure, made at chunk level
-- and inside a function, is called from a nested function, and from an
-- anonymous closure that captures it, with the source and sink outside the
-- closure or inside it. The call reaches the closure the field holds: `pass`
-- hands the taint back, `drop` does not.

local pass = require("lib.tools").pass
local drop = require("lib.tools").drop

local function source()
  return io.read()
end

local function sink(x)
  print(x)
end

local function chunk_alias()
  local tainted = source()
  local passed = pass(tainted)
  sink(passed)
  local dropped = drop(tainted)
  sink(dropped)
end

local function function_alias()
  local pass_too = require("lib.tools").pass
  local function nested()
    local tainted = source()
    local passed = pass_too(tainted)
    sink(passed)
  end
  nested()
end

local function closure_alias()
  local pass_cap = require("lib.tools").pass
  local drop_cap = require("lib.tools").drop
  local run = function(v)
    return pass_cap(v), drop_cap(v)
  end
  local passed, dropped = run(source())
  sink(passed)
  sink(dropped)
end

local function closure_sink()
  local pass_in = require("lib.tools").pass
  local drop_in = require("lib.tools").drop
  local run = function()
    sink(pass_in(source()))
    sink(drop_in(source()))
  end
  run()
end

chunk_alias()
function_alias()
closure_alias()
closure_sink()
