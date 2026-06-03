package main

import (
	"encoding/json"
	"net/http"

	"example.com/cheart/muxmoduleresolution/internal/models"
	"github.com/gorilla/mux"
)

func main() {
	r := mux.NewRouter()
	r.HandleFunc("/accounts", createAccount).Methods("POST")
	http.ListenAndServe(":8080", r)
}

func createAccount(w http.ResponseWriter, r *http.Request) {
	var input models.CreateAccountRequest
	json.NewDecoder(r.Body).Decode(&input)
	w.WriteHeader(http.StatusCreated)
	json.NewEncoder(w).Encode(models.AccountResponse{ID: "acct_123", Email: input.Email})
}
