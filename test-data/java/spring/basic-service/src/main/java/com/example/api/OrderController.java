package com.example.api;

import io.swagger.v3.oas.annotations.Operation;
import io.swagger.v3.oas.annotations.Parameter;
import jakarta.validation.Valid;
import jakarta.validation.constraints.Min;
import jakarta.validation.constraints.NotBlank;
import java.util.Map;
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
import org.springframework.web.bind.annotation.RequestAttribute;
import org.springframework.web.bind.annotation.RequestHeader;
import org.springframework.web.bind.annotation.RequestMapping;
import org.springframework.web.bind.annotation.RequestParam;
import org.springframework.web.bind.annotation.ResponseStatus;
import org.springframework.web.bind.annotation.RestController;
import org.springframework.web.bind.annotation.SessionAttribute;
import reactor.core.publisher.Flux;
import reactor.core.publisher.Mono;

@Validated
@RestController
@RequestMapping(path = "/orders", produces = "application/json")
public class OrderController {
    /**
     * Lists one page of orders for the authenticated tenant.
     * Page size is capped by server configuration.
     */
    @Operation(summary = "List orders", description = "Returns one page of orders.")
    @GetMapping
    public ResponseEntity<OrderListResponse> listOrders(
        @Parameter(name = "pageSize", description = "Page size", required = false)
        @RequestParam(defaultValue = "25") @Min(1) int limit,
        @RequestHeader("x-trace-id") String traceId
    ) {
        HttpHeaders headers = new HttpHeaders();
        headers.add("X-Trace-ID", traceId);
        return ResponseEntity.ok().headers(headers).body(new OrderListResponse(limit));
    }

    /** Creates a new order and returns its identifier. */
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

    /** Custom composed mapping: meta-annotation resolution is unsupported. */
    @GetMapping
    public @interface ApiGetMapping {
        String[] value() default {};
    }

    @ApiGetMapping("/legacy")
    public OrderResponse legacy() {
        return new OrderResponse("o_legacy", "Legacy", null);
    }

    static final String AUDIT_PATH = "/audit";

    @GetMapping(AUDIT_PATH)
    public OrderResponse audit() {
        return new OrderResponse("o_audit", "Audit", null);
    }

    @GetMapping("/profile")
    public OrderResponse profile(
        @SessionAttribute String user,
        @RequestAttribute String tenant
    ) {
        return new OrderResponse(user, tenant, null);
    }

    @GetMapping("/async/{id}")
    public Mono<OrderResponse> getOrderAsync(@PathVariable String id) {
        return Mono.just(new OrderResponse(id, "Sample", null));
    }

    @GetMapping("/stream")
    public Flux<OrderResponse> streamOrders() {
        return Flux.empty();
    }

    @GetMapping("/envelope")
    public ResponseEntity<Map<String, Object>> envelope() {
        return ResponseEntity.ok(Map.of("error", "none"));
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
