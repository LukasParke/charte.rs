package platformweb

import (
	"context"
	"encoding/json"
	"net/http"

	"github.com/gorilla/mux"
)

func NewRouter() *mux.Router {
	return mux.NewRouter()
}

func Anonymous() func(http.Handler) http.Handler {
	return func(next http.Handler) http.Handler {
		return next
	}
}

func AuthMiddleware(_ string) mux.MiddlewareFunc {
	return func(next http.Handler) http.Handler {
		return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			if r.Header.Get("Authorization") == "" {
				w.WriteHeader(http.StatusUnauthorized)
				return
			}
			next.ServeHTTP(w, r)
		})
	}
}

func WriteJSON(_ context.Context, w http.ResponseWriter, value interface{}) {
	w.Header().Set("Content-Type", "application/json")
	_ = json.NewEncoder(w).Encode(value)
}

func BadRequest(_ context.Context, w http.ResponseWriter, _ error) {
	w.WriteHeader(http.StatusBadRequest)
}

func InternalServerError(_ context.Context, w http.ResponseWriter, _ error) {
	w.WriteHeader(http.StatusInternalServerError)
}
