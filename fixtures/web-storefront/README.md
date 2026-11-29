# web-storefront

A small Vite + React + TypeScript storefront: a product list, a cart with a volume-discount line, and a checkout that calls `POST /checkout` on the [`checkout-service`](../checkout-service/) fixture. Coqo uses it to test the web language integration (vtsls, ESLint, Prettier), navigation, live trace and end-to-end flows.

## Layout

| Path                  | What it is                                                                      |
| --------------------- | ------------------------------------------------------------------------------- |
| `src/lib/pricing.ts`  | Cart maths in cents; `volumeDiscount` mirrors the server's `VolumeDiscountRule` |
| `src/lib/catalog.ts`  | The products                                                                    |
| `src/api/checkout.ts` | `POST /checkout`; a 402 (declined) is a result, not an error                    |
| `src/components/`     | `ProductList`, `Cart`, `DiscountLine`                                           |
| `src/App.tsx`         | Wires the cart to the checkout call                                             |
| `*.test.ts(x)`        | Vitest + Testing Library, in jsdom                                              |

## Run it

Node 22.12 or newer. The versions are pinned exactly in `package.json` and `package-lock.json`.

```sh
npm ci
npm test               # vitest run
npm run lint           # eslint
npm run format:check   # prettier
npm run typecheck      # tsc -b
npm run build          # type check, then vite build
npm run dev            # http://localhost:5173, proxies /checkout to localhost:8080
```

For the full flow, start the backend first (`./mvnw -pl checkout-app spring-boot:run` in `../checkout-service`).

## Debug it

- Tests: `npx vitest --inspect-brk --no-file-parallelism`, then attach a Node debugger on port 9229.
- The app: `npm run dev` and use the browser's dev tools; Vite serves source maps.
