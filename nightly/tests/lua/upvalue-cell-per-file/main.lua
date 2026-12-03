-- Another file's local `c` is a different variable: the tainted value written
-- to writer.lua's `c` must not reach this file's `c`.

require "writer"

local function sink(x)
  print(x)
end

local c = "constant"

local function get()
  sink(c)
end

get()
