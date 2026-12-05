<?php
// Guards calls on an untyped property whose class the front end infers: every write to the
// property's name in the program is `new` of a known class (here through a computed
// `new $kind`, as WordPress's `WP_Filesystem_ftpsockets` stores its `ftp` object) or `null`.
// The filesystem object itself is built from a computed class name and reached through a
// global, so its `delete` is resolved by name and the call on its property must be direct.
//
// The other properties are each also written a `Decoy*` in `Unused`, which never runs. Each is
// written in a way that makes its class unknown (a call's value, a by-reference argument), or
// belongs to a class whose properties change other than by name (one written under a computed
// name, one with `__set`), so calls on it go by the receiver's allocation and the decoys' sinks
// stay clean.

class Ftp_Client {
    public function mdel($f) {
        echo $f; // Sink (the property's inferred class)
    }
}

abstract class Fs_Base {
    public function delete($f) {
        return false;
    }
}

class Fs_Sockets extends Fs_Base {
    public $ftp = null;

    public function __construct($opt) {
        $client = 'Ftp_Client';
        $this->ftp = new $client();
    }

    public function close() {
        $this->ftp = null;
    }

    public function delete($f) {
        return $this->ftp->mdel($f);
    }
}

class Target1 {
    public function send($m) {
        echo $m; // Sink (written a call's value)
    }
}

class Target2 {
    public function send($m) {
        echo $m; // Sink (written by reference)
    }
}

class Target3 {
    public function send($m) {
        echo $m; // Sink (a class with a property written under a computed name)
    }
}

class Target4 {
    public function send($m) {
        echo $m; // Sink (a class with __set)
    }
}

class Decoy {
    public function send($m) {
        passthru($m); // Sink (never created -- must stay clean)
    }
}

function make_target1() {
    return new Target1();
}

function fill(&$slot) {
    $slot = new Target2();
}

class Called {
    public $c1;

    public function __construct() {
        $this->c1 = make_target1();
    }

    public function go($m) {
        $this->c1->send($m);
    }
}

class ByRef {
    public $c2;

    public function __construct() {
        fill($this->c2);
    }

    public function go($m) {
        $this->c2->send($m);
    }
}

class Dynamic {
    public $c3;

    public function __construct() {
        $this->c3 = new Target3();
    }

    public function set($k, $v) {
        $this->$k = $v;
    }

    public function go($m) {
        $this->c3->send($m);
    }
}

class Magic {
    private $bag = array();

    public function __construct() {
        $this->c4 = new Target4();
    }

    public function __set($n, $v) {
        $this->bag[$n] = $v;
    }

    public function __get($n) {
        return $this->bag[$n];
    }

    public function go($m) {
        $this->c4->send($m);
    }
}

class Unused {
    public $c1;
    public $c2;
    public $c3;
    public $c4;

    public function init() {
        $this->c1 = new Decoy();
        $this->c2 = new Decoy();
        $this->c3 = new Decoy();
        $this->c4 = new Decoy();
    }
}

function connect($kind) {
    global $store;
    $kind = "Fs_$kind";
    $store = new $kind(array());
}

function remove($f) {
    global $store;
    return $store->delete($f);
}

connect('Sockets');
remove($_GET['a']); // Source

$called = new Called();
$called->go($_GET['b']); // Source
$byref = new ByRef();
$byref->go($_GET['c']); // Source
$dynamic = new Dynamic();
$dynamic->go($_GET['d']); // Source
$magic = new Magic();
$magic->go($_GET['e']); // Source
?>
