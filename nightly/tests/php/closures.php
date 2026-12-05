<?php
// Taint through closures: captured by value, captured by reference, arrow
// function capture, closure passed as an argument, and a callable variable.
$tainted = $_GET['input']; // Source

$byValue = function () use ($tainted) {
    return $tainted;
};
echo $byValue(); // Sink

$out = 'clean';
$byRef = function () use ($tainted, &$out) {
    $out = $tainted;
};
$byRef();
exec($out); // Sink

$arrow = fn() => $tainted;
passthru($arrow()); // Sink

$param = function ($v) {
    return $v;
};
echo $param($tainted); // Sink

function apply($fn, $arg) {
    return $fn($arg);
}
echo apply($param, $tainted); // Sink

$callable = 'strval';
echo $callable($tainted); // Sink

// String callables naming functions the file defines: a concatenation, `call_user_func` and
// `call_user_func_array`, and one whose function drops its argument.
function show($v) {
    echo $v; // Sink
}
$show = 'sh' . 'ow';
$show($tainted);

function run_it($v) {
    exec($v); // Sink
}
call_user_func('run_it', $tainted);

function pass_it($v) {
    passthru($v); // Sink
}
call_user_func_array('pass_it', [$tainted]);

function keep($v) {
    return 'clean';
}
echo call_user_func('keep', $tainted);
?>
