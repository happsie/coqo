package com.acme.checkout;

import com.acme.checkout.order.Order;
import com.acme.checkout.order.OrderLine;
import java.util.List;
import java.util.Map;
import java.util.Optional;
import java.util.UUID;
import java.util.concurrent.ConcurrentHashMap;
import org.springframework.stereotype.Repository;

/** Orders, kept in memory. */
@Repository
public class OrderRepository {
    private final Map<String, Order> byId = new ConcurrentHashMap<>();

    public Order create(CheckoutRequest req) {
        List<OrderLine> lines = req.lines().stream()
                .map(line -> new OrderLine(line.sku(), line.quantity(), line.unitPrice()))
                .toList();
        Order order = new Order(UUID.randomUUID().toString(), req.customerId(), lines);
        byId.put(order.getId(), order);
        return order;
    }

    public Optional<Order> find(String id) {
        return Optional.ofNullable(byId.get(id));
    }
}
