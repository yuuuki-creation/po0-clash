package main

import (
	"context"
	"net/netip"
	"testing"

	"golang.org/x/net/dns/dnsmessage"
)

type echoResolver struct {
	asked []dnsmessage.Question
}

func (r *echoResolver) Query(_ context.Context, bs []byte, _ string, _ netip.AddrPort) ([]byte, error) {
	var parser dnsmessage.Parser
	header, err := parser.Start(bs)
	if err != nil {
		return nil, err
	}
	q, err := parser.Question()
	if err != nil {
		return nil, err
	}
	r.asked = append(r.asked, q)
	header.Response = true
	builder := dnsmessage.NewBuilder(nil, header)
	builder.StartQuestions()
	builder.Question(q)
	builder.StartAnswers()
	builder.UnknownResource(
		dnsmessage.ResourceHeader{Name: q.Name, Type: q.Type, Class: q.Class, TTL: 60},
		dnsmessage.UnknownResource{Type: q.Type, Data: []byte{0, 1, 0}},
	)
	return builder.Finish()
}

func TestAQuestionOfATypeWithoutANameReachesTheResolverAndIsAnswered(t *testing.T) {
	const https = dnsmessage.Type(65)
	builder := dnsmessage.NewBuilder(nil, dnsmessage.Header{ID: 0xbeef, RecursionDesired: true})
	builder.StartQuestions()
	builder.Question(dnsmessage.Question{
		Name:  dnsmessage.MustNewName("phone.tail.example."),
		Type:  https,
		Class: dnsmessage.ClassINET,
	})
	raw, err := builder.Finish()
	if err != nil {
		t.Fatal(err)
	}
	manager := &echoResolver{}
	answer, err := askResolver(context.Background(), manager.Query, raw)
	if err != nil {
		t.Fatal(err)
	}
	if len(manager.asked) != 1 || manager.asked[0].Type != https {
		t.Fatalf("asked %v", manager.asked)
	}
	var parser dnsmessage.Parser
	header, err := parser.Start(answer)
	if err != nil {
		t.Fatal(err)
	}
	if header.ID != 0xbeef {
		t.Fatalf("id %#x", header.ID)
	}
	parser.SkipAllQuestions()
	record, err := parser.AnswerHeader()
	if err != nil || record.Type != https {
		t.Fatalf("answer %v %v", record, err)
	}
}
