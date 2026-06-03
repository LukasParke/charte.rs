package org.springframework.http;

import java.util.LinkedHashMap;
import java.util.Map;

public class HttpHeaders {
    private final Map<String, String> values = new LinkedHashMap<>();

    public void add(String name, String value) {
        values.put(name, value);
    }

    public Map<String, String> values() {
        return values;
    }
}
