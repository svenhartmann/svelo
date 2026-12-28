//! Unit tests for C#/Java/Kotlin endpoint handler extraction (`handlers.rs`).
// SPEC: R7

use crate::handlers::{
    declares, definitions, enclosing_class, of_delegate, of_method, sends_in, simple_type,
};
use crate::source::Source;

fn open_of(src: &Source, signature: &str) -> usize {
    let at = src
        .text
        .find(signature)
        .unwrap_or_else(|| panic!("missing `{signature}`"));
    at + signature.find('(').expect("signature must contain `(`")
}

// SPEC: R7
#[test]
fn of_method_extracts_csharp_attributed_block_and_expression_bodied_handlers() {
    let code = r#"
[ApiController]
public class OrdersController
{
    private readonly IMediator _mediator;

    [HttpPost("/orders")]
    [Authorize(Roles = "admin")]
    public async Task<IActionResult> Create(CreateOrderCommand cmd, CancellationToken ct)
    {
        return Ok(await _mediator.SendAsync(cmd, ct));
    }

    [HttpDelete("/orders/{id}")]
    public Task Delete(Guid id) => _mediator.Send(new DeleteOrderCommand(id));

    public abstract Task Pending(Guid id);
}
"#;
    let src = Source::new("OrdersController.cs".into(), code);
    let create = of_method(&src, "OrdersController", "Create", open_of(&src, "Create("));
    assert_eq!(create.0.as_deref(), Some("OrdersController.Create"));
    assert_eq!(create.1, Some(("OrdersController.cs".into(), 9)));
    assert_eq!(create.2, vec!["CreateOrderCommand"]);

    let delete = of_method(&src, "OrdersController", "Delete", open_of(&src, "Delete("));
    assert_eq!(delete.0.as_deref(), Some("OrdersController.Delete"));
    assert_eq!(delete.2, vec!["DeleteOrderCommand"]);

    let pending = of_method(
        &src,
        "OrdersController",
        "Pending",
        open_of(&src, "Pending("),
    );
    assert!(pending.2.is_empty());
}

// SPEC: R7
#[test]
fn of_method_extracts_java_annotated_handlers_with_nested_generic_parameters() {
    let code = r#"
@RestController
public class PaymentController {
    private final CommandGateway commandGateway;

    @PostMapping("/payments")
    @PreAuthorize("hasRole('PAY')")
    public ResponseEntity<Map<String, List<String>>> pay(
        @RequestBody Map<String, List<String>> meta,
        @Valid InitiatePaymentCommand command
    ) {
        commandGateway.sendAndWait(
            new IdentifiedCommand<InitiatePaymentCommand, Boolean>(command, meta)
        );
        return ResponseEntity.ok().build();
    }
}
"#;
    let src = Source::new("PaymentController.java".into(), code);
    let link = of_method(&src, "PaymentController", "pay", open_of(&src, "pay("));
    assert_eq!(link.0.as_deref(), Some("PaymentController.pay"));
    assert_eq!(
        link.2,
        vec![
            "IdentifiedCommand<InitiatePaymentCommand, Boolean>",
            "InitiatePaymentCommand",
        ]
    );
}

fn sub<'a>(src: &'a Source, needle: &str) -> &'a str {
    let start = src.text.find(needle).unwrap();
    &src.text[start..start + needle.len()]
}

// SPEC: R7
#[test]
fn of_delegate_resolves_lambda_and_same_file_method_group() {
    let code = r#"
app.MapPost("/a", (IMediator mediator) => mediator.Send(new LambdaCommand()));
app.MapPost("/b", LocalHandlers.HandleLocal);
static class LocalHandlers
{
    public static Task HandleLocal(ISender requestSender)
    {
        return requestSender.Send(new LocalCommand());
    }
}
"#;
    let routes = Source::new("Routes.cs".into(), code);

    let lambda = of_delegate(
        &routes,
        &[],
        sub(
            &routes,
            "(IMediator mediator) => mediator.Send(new LambdaCommand())",
        ),
    );
    assert_eq!(lambda, (None, None, vec!["LambdaCommand".into()]));

    let local = of_delegate(&routes, &[], sub(&routes, "LocalHandlers.HandleLocal"));
    assert_eq!(local.0.as_deref(), Some("LocalHandlers.HandleLocal"));
    assert_eq!(local.2, vec!["LocalCommand"]);
}

// SPEC: R7
#[test]
fn of_delegate_resolves_cross_file_and_rejects_missing_or_invalid() {
    let routes_code = r#"
app.MapPost("/c", ExternalHandlers.HandleExternal);
app.MapPost("/d", Missing.Handler);
app.MapPost("/e", Not+Ident);
"#;
    let external_code = r#"
public record ExternalHandlers
{
    public Task HandleExternal(IEventBus eventBus) => eventBus.Send(new ExternalCommand());
}
"#;
    let routes = Source::new("Routes.cs".into(), routes_code);
    let external = Source::new("ExternalHandlers.cs".into(), external_code);
    let others = std::slice::from_ref(&external);

    let cross = of_delegate(
        &routes,
        others,
        sub(&routes, "ExternalHandlers.HandleExternal"),
    );
    assert_eq!(cross.0.as_deref(), Some("ExternalHandlers.HandleExternal"));
    assert_eq!(
        cross.1.as_ref().map(|(f, _)| f.as_str()),
        Some("ExternalHandlers.cs")
    );
    assert_eq!(cross.2, vec!["ExternalCommand"]);

    assert_eq!(
        of_delegate(&routes, others, sub(&routes, "Missing.Handler")),
        (None, None, vec![])
    );
    assert_eq!(
        of_delegate(&routes, others, sub(&routes, "Not+Ident")),
        (None, None, vec![])
    );
}

// SPEC: R7
#[test]
fn declares_and_definitions_handle_generic_array_nullable_and_reject_abstract() {
    let code = r#"
public interface IOrders
{
    Task<string> Handle(int a);
}
public class Orders
{
    public Task<Order> Handle(int a) { return null; }
    public Order[] Handle(string b) { return null; }
    public Order? Handle(Guid id) => null;
    public void Caller() { Handle(1); }
}
"#;
    let src = Source::new("Orders.cs".into(), code);
    assert!(declares(&src, "Handle"));
    assert!(!declares(&src, "Missing"));
    assert!(!declares(&src, "Hand"));

    let lines: Vec<u32> = definitions(&src, "Handle").map(|o| src.line(o)).collect();
    assert_eq!(lines, vec![8, 9, 10]);
}

// SPEC: R7
#[test]
fn enclosing_class_picks_innermost_type_and_skips_semicolon_records() {
    let code = r#"
public record HeaderOnly(int Id);
public class Outer
{
    public struct Inner
    {
        public void InsideInner() {}
    }
    public void InsideOuter() {}
}
void TopLevel() {}
"#;
    let src = Source::new("Nested.cs".into(), code);
    assert_eq!(
        enclosing_class(&src, open_of(&src, "InsideInner(")).as_deref(),
        Some("Inner")
    );
    assert_eq!(
        enclosing_class(&src, open_of(&src, "InsideOuter(")).as_deref(),
        Some("Outer")
    );
    assert_eq!(enclosing_class(&src, open_of(&src, "TopLevel(")), None);
}

// SPEC: R7
#[test]
fn sends_in_resolves_local_reassignments_fields_object_initializers_and_direct_use_cases() {
    let code = r#"
class Handler
{
    private readonly ArchiveOrderCommand _fieldCmd;
    private readonly ShipOrderUseCase _ship;
    private readonly CancelCommandHandler _cancel;
    private readonly ListOrdersQueryHandler<int> _query;

    void Run()
    {
        var a = new StepCommand { Id = 1 };
        var b = a;
        commandBus.send(b);
        _mediator.Send(_fieldCmd);
        _ship.Execute();
        _cancel.Handle();
        _query.Run();
    }
}
"#;
    let run_open = code.find("Run()").unwrap() + 3;
    let found = sends_in(code, (run_open, code.len()));
    assert_eq!(
        found,
        vec![
            "ArchiveOrderCommand",
            "CancelCommandHandler",
            "ListOrdersQueryHandler<int>",
            "ShipOrderUseCase",
            "StepCommand",
        ]
    );
}

// SPEC: R7
#[test]
fn sends_in_bounds_cyclic_variable_hops_without_hanging() {
    let code = r#"
void Cyclic()
{
    var a = b;
    var b = a;
    _mediator.Send(a);
}
"#;
    assert!(sends_in(code, (0, code.len())).is_empty());
}

// SPEC: R7
#[test]
fn sends_in_rejects_lookalike_receivers_methods_factories_keywords_and_comments() {
    let code = r#"
class Controller
{
    private readonly OrderService _orderService;
    private readonly MailClient _mailer;

    void Handle(OrderDto dto)
    {
        // _mediator.Send(new CommentedCommand());
        /* commandGateway.send(new BlockCommentCommand()); */
        _mailer.Send(new EmailMessage());
        _mediator.Publish(new DomainEvent());
        _mediator.Send(BuildCommand(dto));
        _orderService.Execute(dto);
        var x = obj.TypeName dto;
        return;
        await _mediator.Send(return);
    }
}
"#;
    let handle_open = code.find("Handle(").unwrap() + 6;
    assert!(
        sends_in(code, (handle_open, code.len())).is_empty(),
        "lookalikes and comments must not produce sent requests"
    );
}

// SPEC: R7
#[test]
fn simple_type_strips_namespace_generics_and_whitespace() {
    assert_eq!(
        simple_type("Orders.Commands.IdentifiedCommand<CreateOrder, bool>"),
        "IdentifiedCommand"
    );
    assert_eq!(simple_type("  CreateOrderCommand  "), "CreateOrderCommand");
    assert_eq!(simple_type("Ns.PlainType"), "PlainType");
}
