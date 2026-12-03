-- Taints this file's local `c` from a named function.

local function source()
  return io.read()
end

local c

local function set()
  c = source()
end

set()
