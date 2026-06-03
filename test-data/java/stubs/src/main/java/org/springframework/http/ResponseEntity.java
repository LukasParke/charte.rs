package org.springframework.http;

public class ResponseEntity<T> {
    private final int status;
    private final T body;
    private final HttpHeaders headers;

    private ResponseEntity(int status, T body, HttpHeaders headers) {
        this.status = status;
        this.body = body;
        this.headers = headers;
    }

    public int getStatusCodeValue() {
        return status;
    }

    public T getBody() {
        return body;
    }

    public HttpHeaders getHeaders() {
        return headers;
    }

    public static BodyBuilder ok() {
        return new BodyBuilder(HttpStatus.OK.value());
    }

    public static <T> ResponseEntity<T> ok(T body) {
        return new ResponseEntity<>(HttpStatus.OK.value(), body, new HttpHeaders());
    }

    public static BodyBuilder noContent() {
        return new BodyBuilder(HttpStatus.NO_CONTENT.value());
    }

    public static class BodyBuilder {
        private final int status;
        private HttpHeaders headers = new HttpHeaders();

        private BodyBuilder(int status) {
            this.status = status;
        }

        public BodyBuilder headers(HttpHeaders headers) {
            this.headers = headers;
            return this;
        }

        public <T> ResponseEntity<T> body(T body) {
            return new ResponseEntity<>(status, body, headers);
        }

        public <T> ResponseEntity<T> build() {
            return new ResponseEntity<>(status, null, headers);
        }
    }
}
