<?php
// Guards `new $x(...)` whose class name is computed from strings the source spells out: a
// literal, `C::class`, a ternary of them, and a name with a computed part
// (`"Store_$kind"`, as WordPress's `WP_Filesystem()` builds its filesystem object). The object
// gets each class the name can denote, and each one's constructor runs.
//
// `Other` declares the same methods but no name here can denote it, so its sinks stay clean.

abstract class Store_Base {
    public $opt;

    public function __construct($opt) {
        $this->opt = $opt;
    }
}

class Store_Direct extends Store_Base {
    public function delete($f) {
        echo $f; // Sink (a Store_Direct deletes)
    }
}

class Store_Sockets extends Store_Base {
    public function __construct($opt) {
        echo $opt; // Sink (Store_Sockets's own constructor)
        parent::__construct($opt);
    }

    public function delete($f) {
        exec($f); // Sink (a Store_Sockets deletes)
    }
}

class Other {
    public function __construct($opt) {
        passthru($opt); // Sink (never instantiated -- must stay clean)
    }

    public function delete($f) {
        passthru($f); // Sink (never instantiated -- must stay clean)
    }
}

class Logger {
    public function log($m) {
        echo $m; // Sink (a literal class name)
    }
}

class Mailer {
    public function log($m) {
        echo $m; // Sink (a class named by Mailer::class)
    }
}

function connect($kind, $opt) {
    global $store;
    $kind = "Store_$kind";
    $store = new $kind($opt);
}

function remove($f) {
    global $store;
    $store->delete($f);
}

connect('Direct', 'opt');
remove($_GET['a']); // Source
connect('Sockets', $_GET['b']); // Source
remove($_GET['c']); // Source

$class = 'Logger';
$logger = new $class();
$logger->log($_GET['d']); // Source

$class = isset($_GET['e']) ? Mailer::class : 'Logger';
$mailer = new $class();
$mailer->log($_GET['e']); // Source
?>
