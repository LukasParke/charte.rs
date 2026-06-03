package main

import (
	"encoding/json"
	"net/http"

	"example.com/cheart/helperdep"
	"github.com/gorilla/mux"
)

func main() {
	r := mux.NewRouter()
	r.HandleFunc("/external", createExternal).Methods("POST")
	http.ListenAndServe(":8080", r)
}

func createExternal(w http.ResponseWriter, r *http.Request) {
	var request helperdep.ExternalRequest
	_ = json.NewDecoder(r.Body).Decode(&request)
	_ = json.NewEncoder(w).Encode(helperdep.ExternalResponse{ID: "e1"})
}
