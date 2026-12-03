-- A function's local and parameter used by named functions nested in it, as
-- `ns` in Prosody's fallbacks/lxp.lua. The nested functions share the
-- enclosing function's variables, so the tainted parameter reaches both sinks.

local function source()
  return io.read()
end

local function sink(x)
  print(x)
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

parse(source())
