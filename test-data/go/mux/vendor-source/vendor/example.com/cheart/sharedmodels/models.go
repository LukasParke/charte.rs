package sharedmodels

type CreateInvoiceRequest struct {
	Amount int64 `json:"amount"`
}

type InvoiceResponse struct {
	ID     string `json:"id"`
	Amount int64  `json:"amount"`
}
