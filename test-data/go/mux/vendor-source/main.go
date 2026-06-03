package main

import (
	"encoding/json"
	"net/http"

	"example.com/cheart/sharedmodels"
	"github.com/gorilla/mux"
)

func main() {
	r := mux.NewRouter()
	r.HandleFunc("/invoices", createInvoice).Methods("POST")
	http.ListenAndServe(":8080", r)
}

func createInvoice(w http.ResponseWriter, r *http.Request) {
	var input sharedmodels.CreateInvoiceRequest
	json.NewDecoder(r.Body).Decode(&input)
	w.WriteHeader(http.StatusCreated)
	json.NewEncoder(w).Encode(sharedmodels.InvoiceResponse{ID: "inv_123", Amount: input.Amount})
}
