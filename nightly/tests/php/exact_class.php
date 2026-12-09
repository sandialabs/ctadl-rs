<?php
// A call on an object allocated as one class runs that class's method, or the one it
// inherits, never a subclass's override. `call` does not say which class `$o` is, so the
// receiver's allocation decides.
class Base {
    public function get($s) {
        return $s;
    }
}

class Leaky extends Base {
    public function get($s) {
        exec($s); // Sink, but no `Leaky` is allocated
        return '';
    }
}

class Inherits extends Base {
}

function call($o, $s) {
    return $o->get($s);
}

$tainted = $_GET['input']; // Source

echo call(new Base(), $tainted); // Sink
passthru(call(new Inherits(), $tainted)); // Sink
?>
