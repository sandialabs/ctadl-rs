<?php
// Calls that never return: a flow past one is false, and a flow before one, or past a call
// that can return, is real. Each case is a function of its own, since every function is
// analyzed; the calls at the end run the real flows, and the last one never returns.
function stop() {           // every path exits, so it never returns
    exit;
}
function stop_after($m) {   // never returns: it calls only stop()
    echo $m;                // before the stop: real
    stop();
}
function maybe_stop($c) {   // can return
    if ($c) {
        exit;
    }
}
function reads_then_stops() {
    $z = $_GET['z'];
    stop();
    return $z;              // never reached
}
// wp_die has no body here: it never returns by the PHP default models.
function branch_user() {
    if ($_GET['a']) {
        $x = $_GET['x'];
        stop();
    }
    echo $x;                // past stop() on the branch that set $x: false
}
function branch_model() {
    if ($_GET['a']) {
        $y = $_GET['y'];
        wp_die('no');
    }
    echo $y;                // past wp_die on the branch that set $y: false
}
function branch_maybe() {
    if ($_GET['a']) {
        $w = $_GET['w'];
        maybe_stop(false);
    }
    echo $w;                // maybe_stop can return: real
}
function or_die() {
    $f = trim('x') or die('cannot open');
    echo $_GET['c'];        // `or die` stops only when trim's result is falsy: real
}
function caller() {
    echo reads_then_stops(); // never returns: false
}
function same_block() {
    stop_after($_GET['m']);
    echo $_GET['d'];        // past stop_after(): false
}

or_die();
branch_maybe();
same_block();
