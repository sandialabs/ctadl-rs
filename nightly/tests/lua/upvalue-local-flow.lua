-- Locals read in named functions: a chunk-level local, a function's local and
-- parameter read in functions nested in it, and a chunk-level local holding a
-- closure that a named function calls. Each function shares the variable it
-- borrows with the scope that declares it, so the tainted value written there
-- reaches each of the four sinks.

local function source()
  return io.read()
end

local function sink(x)
  print(x)
end

local c = source()

local function leak()
  sink(c)
end

local function parse(data)
  local ns = data
  local function apply()
    sink(ns)
  end
  local function echo()
    sink(data)
  end
  apply()
  echo()
end

local relay = function(x)
  sink(x)
end

local function forward()
  relay(source())
end

leak()
parse(source())
forward()
