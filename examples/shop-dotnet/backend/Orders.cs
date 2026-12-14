// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

namespace Shop.Api;

public sealed class Orders
{
    private sealed class Order
    {
        public int Id { get; init; }
        public decimal Total { get; init; }
        public string ChargeId { get; init; } = "";
        public bool Refunded { get; set; }
    }

    private readonly Dictionary<int, Order> _orders = new();
    private readonly List<(int OrderId, DateTime SentAt)> _receipts = new();
    private int _nextOrder = 1000;

    private static (bool Ok, string ChargeId) ChargeCard(string card, decimal total)
    {
        var declined = card.EndsWith("0002");
        return (!declined, $"ch_{card[^4..]}_{Math.Round(total * 100)}");
    }

    private void SendReceipt(Order order)
    {
        lock (_receipts)
        {
            _receipts.Add((order.Id, DateTime.UtcNow));
        }
        Console.WriteLine($"receipt sent for order {order.Id}");
    }

    public IResult Checkout(string? card, decimal total)
    {
        if (string.IsNullOrEmpty(card))
        {
            return Results.BadRequest(new { error = "Card number required" });
        }
        var charge = ChargeCard(card, total);
        if (!charge.Ok)
        {
            return Results.Json(new { error = "Card declined" }, statusCode: 402);
        }
        Order order;
        lock (_orders)
        {
            order = new Order { Id = _nextOrder++, Total = total, ChargeId = charge.ChargeId };
            _orders[order.Id] = order;
        }
        // The receipt goes out after the response, like a real job queue would.
        _ = Task.Delay(50).ContinueWith(_ =>
        {
            SendReceipt(order);
        });
        return Results.Created($"/api/orders/{order.Id}", new { orderId = order.Id });
    }

    public IResult Refund(int orderId)
    {
        Order? order;
        lock (_orders)
        {
            _orders.TryGetValue(orderId, out order);
        }
        if (order is null)
        {
            return Results.NotFound(new { error = "Unknown order" });
        }
        if (order.Refunded)
        {
            return Results.Conflict(new { error = "Already refunded" });
        }
        order.Refunded = true;
        return Results.Ok(new { refunded = order.Id });
    }
}
