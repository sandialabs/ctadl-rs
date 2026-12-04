-- Module `lib.tools`: exports closures held in locals, not functions defined
-- into the module table, so no function is named `lib.tools.pass`.

local _M = {}

local pass
do
  pass = function(x)
    return x
  end
end
_M.pass = pass

local drop = function(x)
  return "constant"
end
_M.drop = drop

return _M
