// Package billing prices orders on top of a store.
package billing

import (
	"fmt"

	"example.com/go-service/store"
)

// Service charges orders kept in a Store.
type Service struct {
	Orders store.Store
}

// Total is an order's price with tax, in cents.
func (s *Service) Total(id string) (int64, error) {
	o, err := s.Orders.Get(id)
	if err != nil {
		return 0, fmt.Errorf("total of %s: %w", id, err)
	}
	return withTax(o.Cents), nil
}

// Receipt formats an order's total.
func (s *Service) Receipt(id string) (string, error) {
	total, err := s.Total(id)
	if err != nil {
		return "", err
	}
	return fmt.Sprintf("%s: %d.%02d", id, total/100, total%100), nil
}

func withTax(cents int64) int64 {
	return cents + cents/5
}
