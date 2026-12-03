-- Locals read in named functions: a chunk-level local, and a function's local
-- and parameter read in functions nested in it. Each function shares the
-- variable it borrows with the scope that declares it, so the tainted value
-- written there reaches each of the three sinks.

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

leak()
parse(source())
