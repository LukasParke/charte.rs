package model

type SessionStatusResponse struct {
	Authenticated bool   `json:"authenticated"`
	TenantID      string `json:"tenantId,omitempty"`
	Region        string `json:"region,omitempty"`
}

type SubmitSessionRequest struct {
	Message string `json:"message"`
	Count   int32  `json:"count"`
}

type SubmitSessionResponse struct {
	ResponseMessage string `json:"responseMessage"`
	ResponseCount   int32  `json:"responseCount"`
}

type TotalCount struct {
	NumberOfCalls uint64 `json:"numberOfCalls"`
}

type EndpointBreakdown struct {
	RequestedURI  string `json:"requestedUri"`
	NumberOfCalls uint64 `json:"numberOfCalls"`
}

type QueryOptions struct {
	Limit  int32  `json:"limit"`
	Offset int32  `json:"offset"`
	Filter string `json:"filter,omitempty"`
}

type Config struct {
	DatabaseName string `json:"databaseName"`
	SchemaName   string `json:"schemaName"`
}
