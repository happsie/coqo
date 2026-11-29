// A small Go fixture.
package sample

import (
	"fmt"
	"strings"
)

// Limit is a limit.
const Limit = 10

var greeting = "hello"

type Shape interface {
	Area() float64
}

type Circle struct {
	Radius float64
	name   string
}

type Names []string

func (c Circle) Area() float64 {
	return 3.14 * c.Radius * c.Radius
}

func Describe(s Shape) string {
	return fmt.Sprint(strings.ToUpper(greeting), s.Area())
}
