# go-service

A small Go module for gopls's real-server test (`crates/lsp-client/tests/go.rs`).

- `store.Store` is an interface with two implementations in other packages
  (`store/memory.Memory`, `store/audit.Audited`), and `Memory` has a method set
  (`Get`, `Put`, `Len`) that is a superset of the interface's.
- `billing.Service` calls the store, and `cmd/server` calls the service: a call
  hierarchy two levels deep.
- `billing/billing_test.go` is in the package's test files (references).

Run it: `go test ./...` and `go run ./cmd/server`.
