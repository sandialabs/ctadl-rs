<?php
// Names imported with `use`: functions, classes, aliases, namespaces and groups
namespace Lib\Util {
    function run_f($x) {
        exec($x); // Sink: use function
    }
    function sub_f($x) {
        exec($x); // Sink: through a namespace alias
    }
    class Runner {
        static function go($x) {
            exec($x); // Sink: use class
        }
    }
    class Other {
        static function go($x) {
            exec($x); // Sink: use class as alias
        }
    }
    class Grouped {
        static function go($x) {
            exec($x); // Sink: group use
        }
    }
    class Base {
        static function inherited($x) {
            exec($x); // Sink: a class extending an imported class
        }
    }
    function local_f($x) {
        echo $x; // Not reached: App calls its own local_f
    }
}

namespace App {
    use function Lib\Util\run_f;
    use Lib\Util\Runner;
    use Lib\Util\Other as O;
    use Lib\Util;
    use Lib\Util\{Grouped, Base};

    class Child extends Base {
    }

    function local_f($x) {
        echo "safe";
    }

    $t = $_GET['q'];
    run_f($t);
    Runner::go($t);
    O::go($t);
    Util\sub_f($t);
    Grouped::go($t);
    Child::inherited($t);
    local_f($t);
}
