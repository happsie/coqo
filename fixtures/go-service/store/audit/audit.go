// Package audit wraps a Store and counts what goes through it.
package audit

import "example.com/go-service/store"

// Audited is a store.Store that counts reads and writes.
type Audited struct {
	Inner  store.Store
	Reads  int
	Writes int
}

// Get implements store.Store.
func (a *Audited) Get(id string) (store.Order, error) {
	a.Reads++
	return a.Inner.Get(id)
}

// Put implements store.Store.
func (a *Audited) Put(o store.Order) error {
	a.Writes++
	return a.Inner.Put(o)
}
