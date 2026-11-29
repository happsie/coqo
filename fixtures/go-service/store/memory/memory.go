// Package memory is a Store that keeps orders in a map.
package memory

import "example.com/go-service/store"

// Memory is an in-memory store.
type Memory struct {
	orders map[string]store.Order
}

// New returns an empty Memory.
func New() *Memory {
	return &Memory{orders: map[string]store.Order{}}
}

// Get implements store.Store.
func (m *Memory) Get(id string) (store.Order, error) {
	o, ok := m.orders[id]
	if !ok {
		return store.Order{}, store.ErrNotFound
	}
	return o, nil
}

// Put implements store.Store.
func (m *Memory) Put(o store.Order) error {
	m.orders[o.ID] = o
	return nil
}

// Len is how many orders there are. It is not part of store.Store.
func (m *Memory) Len() int {
	return len(m.orders)
}
