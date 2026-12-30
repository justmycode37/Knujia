package main
import (
	"fmt"
	x "a/b"
)
// Queue holds jobs. More.
type Queue struct { items []int; Max int }
type Run interface { Go(a int) error }
type (
	A int
	B = string
)
const Max = 3
const (
	P = iota
	Q
)
var v, w = 1, 2
// Next takes one.
func (q *Queue[T]) Next(wait int) (int, error) { return fmt.Sprint(q.items) }
func main() { Next(3) }
