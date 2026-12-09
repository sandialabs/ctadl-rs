<?php
// A source on a superglobal: each flow's code flow opens where its function reads $_GET.
function f() {
  $a = $_GET['a'];
  echo $a; // Sink
}
function g() {
  $b = $_GET['b'];
  return $b;
}
f();
echo g(); // Sink
