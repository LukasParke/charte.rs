package model

import (
	"encoding/json"
	"errors"
)

type ResourceBase struct {
	ID        string `json:"id"`
	Revision int64  `json:"revision"`
}

type UsageSummary struct {
	ResourceBase
	TotalRequests int64 `json:"totalRequests"`
}

type PaymentMethod interface {
	PaymentType() string
}

type CardPayment struct {
	Type        string `json:"type" validate:"oneof=card"`
	LastFour    string `json:"lastFour"`
	Network     string `json:"network"`
	DisplayName string `json:"displayName,omitempty"`
}

func (CardPayment) PaymentType() string {
	return "card"
}

type WirePayment struct {
	Type          string `json:"type" validate:"oneof=wire"`
	RoutingNumber string `json:"routingNumber"`
	AccountAlias  string `json:"accountAlias"`
}

func (WirePayment) PaymentType() string {
	return "wire"
}

type PaymentEnvelope struct {
	ID      string        `json:"id"`
	Method PaymentMethod `json:"method"`
}

type FlexibleMetadata struct {
	Value any             `json:"value"`
	Raw   json.RawMessage `json:"raw,omitempty"`
}

type DynamicPayload interface {
	DynamicPayload()
}

type DynamicEnvelope struct {
	Payload DynamicPayload `json:"payload"`
}

func (d *DynamicEnvelope) UnmarshalJSON(data []byte) error {
	var raw map[string]json.RawMessage
	if err := json.Unmarshal(data, &raw); err != nil {
		return err
	}
	if _, ok := raw["payload"]; !ok {
		return errors.New("payload missing")
	}
	return nil
}

type SessionProbeResponse struct {
	Authenticated bool   `json:"authenticated"`
	TenantID      string `json:"tenantId,omitempty"`
	Subject       string `json:"subject,omitempty"`
}
