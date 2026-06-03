package main

import (
	"encoding/json"
	"net/http"

	"github.com/gorilla/mux"
)

const (
	apiPrefix = "/api"
	v1Prefix  = apiPrefix + "/v1"
)

type CreateWidgetRequest struct {
	Name string `json:"name"`
}

type WidgetResponse struct {
	ID string `json:"id"`
}

func main() {
	r := mux.NewRouter()
	widgetsPath := v1Prefix + "/widgets"
	r.HandleFunc(widgetsPath, func(w http.ResponseWriter, r *http.Request) {
		var request CreateWidgetRequest
		_ = json.NewDecoder(r.Body).Decode(&request)
		_ = json.NewEncoder(w).Encode(WidgetResponse{ID: "w1"})
	}).Methods("POST")
	r.Handle("/wrapped", anonymous()(http.HandlerFunc(wrappedHandler))).Methods("GET")
	r.PathPrefix("/assets").Handler(http.StripPrefix("/assets", http.FileServer(http.Dir("./public"))))
	http.ListenAndServe(":8080", r)
}

func anonymous() func(http.Handler) http.Handler {
	return func(next http.Handler) http.Handler {
		return next
	}
}

func wrappedHandler(w http.ResponseWriter, r *http.Request) {
	w.Header().Set("Content-Type", "application/json")
	_ = json.NewEncoder(w).Encode(WidgetResponse{ID: "wrapped"})
}
