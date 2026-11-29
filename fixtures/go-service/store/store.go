// Package store is where orders are kept.
package store

import "errors"

// ErrNotFound is returned when an order does not exist.
var ErrNotFound = errors.New("order not found")

// Order is a priced order.
type Order struct {
	ID    string
	Cents int64
}

// Store keeps orders. Memory and Audited implement it.
type Store interface {
	// Get returns the order with id, or ErrNotFound.
	Get(id string) (Order, error)
	// Put saves an order.
	Put(o Order) error
}
