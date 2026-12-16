SELECT o.* FROM orders o JOIN customers c ON c.id = o.customer_id WHERE c.email = 'user4242@example.com';
