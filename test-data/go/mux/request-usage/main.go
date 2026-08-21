package main

import (
	"encoding/json"
	"io"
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
	r.HandleFunc("/widgets/raw", importWidget).Methods("POST")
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
func importWidget(w http.ResponseWriter, r *http.Request) {
	body, err := io.ReadAll(r.Body)
	if err != nil {
		http.Error(w, "bad body", http.StatusBadRequest)
		return
	}
	w.WriteHeader(http.StatusAccepted)
	json.NewEncoder(w).Encode(WidgetResponse{ID: string(body)})
}
