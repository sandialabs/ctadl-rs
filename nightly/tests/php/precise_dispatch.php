<?php
// Guards method calls whose receiver class is known from the source: `$this`, a typed parameter
// or property, and `static::`. Each resolves over that class's hierarchy, not by method name.
//
// Every object is built by `make($class)`, a class named at run time, so no allocation in the
// program says which class a receiver is: only the declared types and the enclosing class do.
// `Unrelated` and `Audit` declare methods with the same names as the real targets but are never
// instantiated, so their sinks must stay clean.

interface Runner {
    public function run($v);
}

class Base implements Runner {
    public function run($v) {
        $this->emit($v);
    }

    public function emit($v) {
        echo $v; // Sink (a Base runs Base::emit)
    }
}

class Loud extends Base {
    public function emit($v) {
        echo 'loud: ' . $v; // Sink (a Loud runs its own emit)
    }
}

class Unrelated {
    public function run($v) {
        passthru($v); // Sink (never instantiated -- must stay clean)
    }

    public function emit($v) {
        exec($v); // Sink (never instantiated -- must stay clean)
    }
}

class Logger {
    public function log($m) {
        echo $m; // Sink (the property's declared class)
    }
}

class Audit {
    public function log($m) {
        exec($m); // Sink (never instantiated -- must stay clean)
    }
}

class Service {
    private Logger $logger;

    public function __construct() {
        $class = 'Logger';
        $this->logger = make($class);
    }

    public function act($v) {
        $this->logger->log($v);
        static::finish($v);
    }

    public static function finish($v) {
    }
}

class LoudService extends Service {
    public static function finish($v) {
        echo 'done: ' . $v; // Sink (late static binding)
    }
}

function handle(Runner $r, $v) {
    $r->run($v);
}

function serve(Service $s, $v) {
    $s->act($v);
}

$base = 'Base';
handle(make($base), $_GET['a']); // Source
$loud = 'Loud';
handle(make($loud), $_GET['b']); // Source
$service = 'LoudService';
serve(make($service), $_GET['c']); // Source

function make($class) {
    return new $class();
}
?>
