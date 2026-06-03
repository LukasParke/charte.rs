package jakarta.ws.rs.core;

import java.net.URI;
import java.util.LinkedHashMap;
import java.util.Map;

public class Response {
    private final int status;
    private final Object entity;
    private final Map<String, Object> headers;

    private Response(int status, Object entity, Map<String, Object> headers) {
        this.status = status;
        this.entity = entity;
        this.headers = headers;
    }

    public int getStatus() {
        return status;
    }

    public Object getEntity() {
        return entity;
    }

    public Map<String, Object> getHeaders() {
        return headers;
    }

    public static ResponseBuilder ok(Object entity) {
        return status(Status.OK).entity(entity);
    }

    public static ResponseBuilder status(Status status) {
        return status(status.statusCode);
    }

    public static ResponseBuilder status(int status) {
        return new ResponseBuilder(status);
    }

    public static ResponseBuilder noContent() {
        return status(Status.NO_CONTENT);
    }

    public static ResponseBuilder created(URI uri) {
        return status(Status.CREATED).header("Location", uri);
    }

    public enum Status {
        OK(200),
        CREATED(201),
        NO_CONTENT(204);

        private final int statusCode;

        Status(int statusCode) {
            this.statusCode = statusCode;
        }
    }

    public static class ResponseBuilder {
        private final int status;
        private Object entity;
        private final Map<String, Object> headers = new LinkedHashMap<>();

        private ResponseBuilder(int status) {
            this.status = status;
        }

        public ResponseBuilder entity(Object entity) {
            this.entity = entity;
            return this;
        }

        public ResponseBuilder header(String name, Object value) {
            headers.put(name, value);
            return this;
        }

        public Response build() {
            return new Response(status, entity, headers);
        }
    }
}
