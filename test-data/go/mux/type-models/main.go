package main

import (
	"encoding/json"
	"net/http"

	"github.com/gorilla/mux"
)

func main() {
	r := mux.NewRouter()
	r.HandleFunc("/projects", createProject).Methods("POST")
	http.ListenAndServe(":8080", r)
}

func createProject(w http.ResponseWriter, r *http.Request) {
	var input ProjectRequest
	json.NewDecoder(r.Body).Decode(&input)
	w.WriteHeader(http.StatusCreated)
	json.NewEncoder(w).Encode(ProjectResponse{ID: input.Name})
}
