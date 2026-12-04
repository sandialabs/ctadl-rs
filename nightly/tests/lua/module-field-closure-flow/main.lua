-- A local alias to a module field that holds a closure, made at chunk level
-- and inside a function, is called from a nested function. The call reaches
-- the closure the field holds: `pass` hands the taint back, `drop` does not.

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

chunk_alias()
function_alias()
