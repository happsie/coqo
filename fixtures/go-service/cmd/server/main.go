// Command server prints a receipt.
package main

import (
	"fmt"

	"example.com/go-service/billing"
	"example.com/go-service/store"
	"example.com/go-service/store/audit"
	"example.com/go-service/store/memory"
)

func main() {
	mem := memory.New()
	_ = mem.Put(store.Order{ID: "o-1", Cents: 2500})
	svc := &billing.Service{Orders: &audit.Audited{Inner: mem}}
	receipt, err := svc.Receipt("o-1")
	if err != nil {
		fmt.Println("error:", err)
		return
	}
	fmt.Println(receipt)
}
