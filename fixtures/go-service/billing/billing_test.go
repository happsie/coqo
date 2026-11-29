package billing

import (
	"testing"

	"example.com/go-service/store"
	"example.com/go-service/store/memory"
)

func TestTotalAddsTax(t *testing.T) {
	m := memory.New()
	_ = m.Put(store.Order{ID: "a", Cents: 1000})
	s := &Service{Orders: m}
	got, err := s.Total("a")
	if err != nil || got != 1200 {
		t.Fatalf("Total = %d, %v", got, err)
	}
}
