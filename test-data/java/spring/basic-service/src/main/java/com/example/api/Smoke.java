package com.example.api;

import org.springframework.http.ResponseEntity;

public class Smoke {
    public static void main(String[] args) {
        OrderController controller = new OrderController();
        ResponseEntity<OrderController.OrderResponse> found = controller.getOrder("o_123");
        OrderController.OrderResponse created = controller.createOrder(
            new OrderController.CreateOrderRequest("Sample"),
            "session"
        );

        if (found.getStatusCodeValue() != 200 || !"Sample".equals(created.name())) {
            throw new IllegalStateException("Spring fixture smoke check failed");
        }

        System.out.println("spring fixture ok");
    }
}
