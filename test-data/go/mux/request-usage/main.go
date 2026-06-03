package main

import (
	"encoding/json"
	"net/http"

	"github.com/gorilla/mux"
)

type CreateWidgetRequest struct {
	Name string `json:"name"`
}

type WidgetResponse struct {
	ID string `json:"id"`
}

func main() {
	r := mux.NewRouter()
	r.HandleFunc("/widgets/{id}", getWidget).Methods("GET")
	r.HandleFunc("/widgets", createWidget).Methods("POST")
	http.ListenAndServe(":8080", r)
}

func getWidget(w http.ResponseWriter, r *http.Request) {
	id := mux.Vars(r)["id"]
	filter := r.URL.Query().Get("filter")
	trace := r.Header.Get("x-trace-id")
	cookie, _ := r.Cookie("session")
	_, _, _ = filter, trace, cookie
	json.NewEncoder(w).Encode(WidgetResponse{ID: id})
}

func createWidget(w http.ResponseWriter, r *http.Request) {
	var input CreateWidgetRequest
	json.NewDecoder(r.Body).Decode(&input)
	w.WriteHeader(http.StatusCreated)
	json.NewEncoder(w).Encode(WidgetResponse{ID: input.Name})
}
