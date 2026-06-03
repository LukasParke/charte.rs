package com.example.api;

import jakarta.validation.Valid;
import jakarta.validation.constraints.Min;
import jakarta.validation.constraints.NotBlank;
import org.springframework.http.HttpHeaders;
import org.springframework.http.HttpStatus;
import org.springframework.http.ResponseEntity;
import org.springframework.validation.annotation.Validated;
import org.springframework.web.bind.annotation.CookieValue;
import org.springframework.web.bind.annotation.DeleteMapping;
import org.springframework.web.bind.annotation.GetMapping;
import org.springframework.web.bind.annotation.ModelAttribute;
import org.springframework.web.bind.annotation.PathVariable;
import org.springframework.web.bind.annotation.PostMapping;
import org.springframework.web.bind.annotation.RequestBody;
import org.springframework.web.bind.annotation.RequestHeader;
import org.springframework.web.bind.annotation.RequestMapping;
import org.springframework.web.bind.annotation.RequestParam;
import org.springframework.web.bind.annotation.ResponseStatus;
import org.springframework.web.bind.annotation.RestController;

@Validated
@RestController
@RequestMapping(path = "/orders", produces = "application/json")
public class OrderController {
    @GetMapping
    public ResponseEntity<OrderListResponse> listOrders(
        @RequestParam(defaultValue = "25") @Min(1) int limit,
        @RequestHeader("x-trace-id") String traceId
    ) {
        HttpHeaders headers = new HttpHeaders();
        headers.add("X-Trace-ID", traceId);
        return ResponseEntity.ok().headers(headers).body(new OrderListResponse(limit));
    }

    @PostMapping(consumes = "application/json")
    @ResponseStatus(HttpStatus.CREATED)
    public OrderResponse createOrder(@Valid @RequestBody CreateOrderRequest request, @CookieValue("session") String session) {
        return new OrderResponse("o_123", request.name(), session);
    }

    @GetMapping("/{id}")
    public ResponseEntity<OrderResponse> getOrder(@PathVariable String id) {
        return ResponseEntity.ok(new OrderResponse(id, "Sample", null));
    }

    @DeleteMapping("/{id}")
    public ResponseEntity<Void> deleteOrder(@PathVariable String id) {
        return ResponseEntity.noContent().build();
    }

    @GetMapping("/search")
    public OrderListResponse search(@ModelAttribute OrderSearch search) {
        return new OrderListResponse(search.limit());
    }

    public record CreateOrderRequest(@NotBlank String name) {
    }

    public record OrderResponse(String id, String name, String session) {
    }

    public record OrderListResponse(int limit) {
    }

    public record OrderSearch(String q, int limit) {
    }
}
