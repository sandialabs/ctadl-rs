-- A source on a global: the code flow opens with a `source` step where f reads
-- `secret`, at f's call.

local function f()
  local y = secret
  return y
end

local x = f()
print(x)
