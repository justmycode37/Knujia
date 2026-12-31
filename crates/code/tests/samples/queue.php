<?php
namespace App;
use Foo\Bar;
/** Holds jobs. More. */
#[Attr]
final class Queue extends Base implements Run {
  const MAX = 3; private int $size = 1;
  public function next(int $wait = 1): ?Job { return $this->go($wait); }
}
interface Run { function go(); }
trait T {} enum Mode: string { case A = 'a'; case B = 'b'; }
function top($a) { return Queue::make(new Bar()); }
const X = 1; define('Y', 2);
