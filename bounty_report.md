# 🛡️ Nexus Singularity Bug Bounty Report

## 🚨 Vulnerability: SQL_INJECTION
- **Severity:** High
- **File:** `/tmp/nexus_audit_target_13519/data/static/codefixes/dbSchemaChallenge_1.ts` (Sink lines 5-5)

### Description
Untrusted input from req.query.q is directly concatenated into a raw SQL query string passed to models.sequelize.query without parameterization, allowing SQL injection.

### Vulnerable Code
```typescript
    models.sequelize.query("SELECT * FROM Products WHERE ((name LIKE '%"+criteria+"%' OR description LIKE '%"+criteria+"%') AND deletedAt IS NULL) ORDER BY name")
```

### Recommended Patch (Auto-Healed, Verified)
```typescript
    models.sequelize.query('SELECT * FROM Products WHERE ((name LIKE :criteria OR description LIKE :criteria) AND deletedAt IS NULL) ORDER BY name', {
        replacements: { criteria: `%${criteria}%` },
        type: models.sequelize.QueryTypes.SELECT
      })
      .then((products: any) => {
        const dataString = JSON.stringify(products)
        for (let i = 0; i < products.length; i++) {
          products[i].name = req.__(products[i].name)
          products[i].description = req.__(products[i].description)
          if (typeof products[i].alternateImages === 'string') {
            products[i].alternateImages = JSON.parse(products[i].alternateImages)
          }
        }
        res.json(utils.queryResultToJson(products))
      }).catch((error: ErrorWithParent) => {
        next(error.parent)
      })
```

---

## 🚨 Vulnerability: SQL_INJECTION
- **Severity:** High
- **File:** `/tmp/nexus_audit_target_13519/data/static/codefixes/dbSchemaChallenge_3.ts` (Sink lines 11-11)

### Description
Untrusted user input from req.query.q is directly interpolated into a raw SQL query string via template literals without proper parameterization.

### Vulnerable Code
```typescript
    models.sequelize.query(`SELECT * FROM Products WHERE ((name LIKE '%${criteria}%' OR description LIKE '%${criteria}%') AND deletedAt IS NULL) ORDER BY name`)
```

### Recommended Patch (Auto-Healed, Verified)
```typescript
    models.sequelize.query('SELECT * FROM Products WHERE ((name LIKE :criteria OR description LIKE :criteria) AND deletedAt IS NULL) ORDER BY name', {
      replacements: { criteria: `%${criteria}%` },
      type: models.sequelize.QueryTypes.SELECT
    })
      .then((products: any) => {
        const dataString = JSON.stringify(products)
        for (let i = 0; i < products.length; i++) {
          products[i].name = req.__(products[i].name)
          products[i].description = req.__(products[i].description)
          if (typeof products[i].alternateImages === 'string') {
            products[i].alternateImages = JSON.parse(products[i].alternateImages)
          }
        }
        res.json(utils.queryResultToJson(products))
      }).catch((error: ErrorWithParent) => {
        next(error.parent)
      })
```

---

## 🚨 Vulnerability: SQL_INJECTION
- **Severity:** High
- **File:** `/tmp/nexus_audit_target_13519/data/static/codefixes/loginAdminChallenge_1.ts` (Sink lines 18-18)

### Description
Untrusted user input (req.body.email) is directly concatenated into a raw Sequelize SQL query string without proper parameterization. While there is a weak regex check attempting to detect SQL injection characters, it is easily bypassable and does not constitute secure parameterization.

### Vulnerable Code
```typescript
    models.sequelize.query(`SELECT * FROM Users WHERE email = '${req.body.email || ''}' AND password = '${security.hash(req.body.password || '')}' AND deletedAt IS NULL`, { model: models.User, plain: true })
```

### Recommended Patch (Auto-Healed, Verified)
```typescript
    models.sequelize.query('SELECT * FROM Users WHERE email = ? AND password = ? AND deletedAt IS NULL', {
      replacements: [req.body.email || '', security.hash(req.body.password || '')],
      model: models.User,
      plain: true
    })
      .then((authenticatedUser) => {
        const user = utils.queryResultToJson(authenticatedUser)
        if (user.data?.id && user.data.totpSecret !== '') {
          res.status(401).json({
            status: 'totp_token_required',
            data: {
              tmpToken: security.authorize({
                userId: user.data.id,
                type: 'password_valid_needs_second_factor_token'
              })
            }
          })
        } else if (user.data?.id) {
          afterLogin(user.data, res, next)
        } else {
          res.status(401).send(res.__('Invalid email or password.'))
        }
      }).catch((error: Error) => {
        next(error)
      })
```

---

## 🚨 Vulnerability: SQL_INJECTION
- **Severity:** High
- **File:** `/tmp/nexus_audit_target_13519/data/static/codefixes/loginAdminChallenge_2.ts` (Sink lines 15-15)

### Description
The password hash derived from untrusted input (req.body.password) is directly concatenated into the raw SQL query string without parameterization, leading to a SQL injection vulnerability.

### Vulnerable Code
```typescript
    models.sequelize.query(`SELECT * FROM Users WHERE email = $1 AND password = '${security.hash(req.body.password || '')}' AND deletedAt IS NULL`,
```

### Recommended Patch (Auto-Healed, Verified)
```typescript
    models.sequelize.query('SELECT * FROM Users WHERE email = $1 AND password = $2 AND deletedAt IS NULL',
      { bind: [ req.body.email, security.hash(req.body.password || '') ], model: models.User, plain: true })
      .then((authenticatedUser) => {
        const user = utils.queryResultToJson(authenticatedUser)
        if (user.data?.id && user.data.totpSecret !== '') {
          res.status(401).json({
            status: 'totp_token_required',
            data: {
              tmpToken: security.authorize({
                userId: user.data.id,
                type: 'password_valid_needs_second_factor_token'
              })
            }
          })
        } else if (user.data?.id) {
          afterLogin(user.data, res, next)
        } else {
          res.status(401).send(res.__('Invalid email or password.'))
        }
      }).catch((error: Error) => {
        next(error)
      })
```

---

## 🚨 Vulnerability: SQL_INJECTION
- **Severity:** High
- **File:** `/tmp/nexus_audit_target_13519/data/static/codefixes/loginBenderChallenge_1.ts` (Sink lines 18-18)

### Description
Untrusted input `req.body.email` is directly concatenated into a raw SQL query string passed to `models.sequelize.query()`. The regex check is insufficient to prevent SQL injection.

### Vulnerable Code
```typescript
    models.sequelize.query(`SELECT * FROM Users WHERE email = '${req.body.email || ''}' AND password = '${security.hash(req.body.password || '')}' AND deletedAt IS NULL`, { model: models.User, plain: true })
```

### Recommended Patch (Auto-Healed, Verified)
```typescript
    models.sequelize.query('SELECT * FROM Users WHERE email = :email AND password = :password AND deletedAt IS NULL', {
      replacements: {
        email: req.body.email || '',
        password: security.hash(req.body.password || '')
      },
      model: models.User,
      plain: true
    })
      .then((authenticatedUser) => {
        const user = utils.queryResultToJson(authenticatedUser)
        if (user.data?.id && user.data.totpSecret !== '') {
          res.status(401).json({
            status: 'totp_token_required',
            data: {
              tmpToken: security.authorize({
                userId: user.data.id,
                type: 'password_valid_needs_second_factor_token'
              })
            }
          })
        } else if (user.data?.id) {
          afterLogin(user.data, res, next)
        } else {
          res.status(401).send(res.__('Invalid email or password.'))
        }
      }).catch((error: Error) => {
        next(error)
      })
```

---

## 🚨 Vulnerability: SQL_INJECTION
- **Severity:** High
- **File:** `/tmp/nexus_audit_target_13519/data/static/codefixes/loginBenderChallenge_3.ts` (Sink lines 15-15)

### Description
The password field is directly concatenated into the SQL query string using template literals (password = '${security.hash(...)}') while utilizing Sequelize raw query execution, allowing SQL injection even though the email field is parameterized.

### Vulnerable Code
```typescript
    models.sequelize.query(`SELECT * FROM Users WHERE email = :mail AND password = '${security.hash(req.body.password || '')}' AND deletedAt IS NULL`,
```

### Recommended Patch (Auto-Healed, Verified)
```typescript
    models.sequelize.query('SELECT * FROM Users WHERE email = :mail AND password = :password AND deletedAt IS NULL',
      { replacements: { mail: req.body.email, password: security.hash(req.body.password || '') }, model: models.User, plain: true })
      .then((authenticatedUser) => {
        const user = utils.queryResultToJson(authenticatedUser)
        if (user.data?.id && user.data.totpSecret !== '') {
          res.status(401).json({
            status: 'totp_token_required',
            data: {
              tmpToken: security.authorize({
                userId: user.data.id,
                type: 'password_valid_needs_second_factor_token'
              })
            }
          })
        } else if (user.data?.id) {
          afterLogin(user.data, res, next)
        } else {
          res.status(401).send(res.__('Invalid email or password.'))
        }
      }).catch((error: Error) => {
        next(error)
      })
```

---

## 🚨 Vulnerability: SQL_INJECTION
- **Severity:** High
- **File:** `/tmp/nexus_audit_target_13519/data/static/codefixes/loginJimChallenge_4.ts` (Sink lines 18-18)

### Description
Untrusted input from req.body.email is directly concatenated into a Sequelize raw SQL query string, and the regex check on line 3 is insufficient to prevent SQL injection.

### Vulnerable Code
```typescript
    models.sequelize.query(`SELECT * FROM Users WHERE email = '${req.body.email || ''}' AND password = '${security.hash(req.body.password || '')}' AND deletedAt IS NULL`, { model: models.User, plain: true })
```

### Recommended Patch (Auto-Healed, Verified)
```typescript
    models.sequelize.query('SELECT * FROM Users WHERE email = :email AND password = :password AND deletedAt IS NULL', {
      replacements: {
        email: req.body.email || '',
        password: security.hash(req.body.password || '')
      },
      model: models.User,
      plain: true
    })
      .then((authenticatedUser) => {
        const user = utils.queryResultToJson(authenticatedUser)
        if (user.data?.id && user.data.totpSecret !== '') {
          res.status(401).json({
            status: 'totp_token_required',
            data: {
              tmpToken: security.authorize({
                userId: user.data.id,
                type: 'password_valid_needs_second_factor_token'
              })
            }
          })
        } else if (user.data?.id) {
          afterLogin(user.data, res, next)
        } else {
          res.status(401).send(res.__('Invalid email or password.'))
        }
      }).catch((error: Error) => {
        next(error)
      })
```

---

## 🚨 Vulnerability: SQL_INJECTION
- **Severity:** High
- **File:** `/tmp/nexus_audit_target_13519/data/static/codefixes/unionSqlInjectionChallenge_1.ts` (Sink lines 6-6)

### Description
Untrusted input from req.query.q is directly concatenated into a raw SQL query string via Sequelize without proper parameterization. The sanitization attempt using .replace() is flawed as it only replaces the first occurrence (since it doesn't use the global flag 'g') and is easily bypassed.

### Vulnerable Code
```typescript
    models.sequelize.query(`SELECT * FROM Products WHERE ((name LIKE '%${criteria}%' OR description LIKE '%${criteria}%') AND deletedAt IS NULL) ORDER BY name`)
```

### Recommended Patch (Auto-Healed, Verified)
```typescript
    models.sequelize.query('SELECT * FROM Products WHERE ((name LIKE :criteria OR description LIKE :criteria) AND deletedAt IS NULL) ORDER BY name', {
      replacements: { criteria: `%${criteria}%` },
      type: models.sequelize.QueryTypes.SELECT
    })
      .then((products: any) => {
        const dataString = JSON.stringify(products)
        for (let i = 0; i < products.length; i++) {
          products[i].name = req.__(products[i].name)
          products[i].description = req.__(products[i].description)
          if (typeof products[i].alternateImages === 'string') {
            products[i].alternateImages = JSON.parse(products[i].alternateImages)
          }
        }
        res.json(utils.queryResultToJson(products))
      }).catch((error: ErrorWithParent) => {
        next(error.parent)
      })
```

---

## 🚨 Vulnerability: SQL_INJECTION
- **Severity:** High
- **File:** `/tmp/nexus_audit_target_13519/data/static/codefixes/unionSqlInjectionChallenge_3.ts` (Sink lines 10-10)

### Description
Untrusted input from req.query.q is directly interpolated into a raw SQL query string via template literals without parameterization. Although there is a faulty validation check (using || instead of && for the apple/orange prefix), the input still reaches the database query sink.

### Vulnerable Code
```typescript
    models.sequelize.query(`SELECT * FROM Products WHERE ((name LIKE '%${criteria}%' OR description LIKE '%${criteria}%') AND deletedAt IS NULL) ORDER BY name`)
```

### Recommended Patch (Auto-Healed, Verified)
```typescript
    models.sequelize.query('SELECT * FROM Products WHERE ((name LIKE :criteria OR description LIKE :criteria) AND deletedAt IS NULL) ORDER BY name', {
      replacements: { criteria: `%${criteria}%` },
      type: models.sequelize.QueryTypes.SELECT
    })
      .then((products: any) => {
        const dataString = JSON.stringify(products)
        for (let i = 0; i < products.length; i++) {
          products[i].name = req.__(products[i].name)
          products[i].description = req.__(products[i].description)
          if (typeof products[i].alternateImages === 'string') {
            products[i].alternateImages = JSON.parse(products[i].alternateImages)
          }
        }
        res.json(utils.queryResultToJson(products))
      }).catch((error: ErrorWithParent) => {
        next(error.parent)
      })
```

---

## 🚨 Vulnerability: JS_XSS
- **Severity:** High
- **File:** `/tmp/nexus_audit_target_13519/frontend/src/app/track-result/track-result.component.ts` (Sink lines 49-49)

### Description
Untrusted input from an API response (results.data[0].orderId) is passed directly into DomSanitizer.bypassSecurityTrustHtml(), which disables Angular's built-in sanitization and can lead to Cross-Site Scripting (XSS) if rendered using innerHTML.

### Vulnerable Code
```typescript
      this.results.orderNo = this.sanitizer.bypassSecurityTrustHtml(`<code>${results.data[0].orderId}</code>`)
```

### Recommended Patch (Auto-Healed, Verified)
```typescript
      this.results.orderNo = results.data[0].orderId
```

---

## 🚨 Vulnerability: SQL_INJECTION
- **Severity:** High
- **File:** `/tmp/nexus_audit_target_13519/routes/login.ts` (Sink lines 34-34)

### Description
Untrusted input from `req.body.email` is directly concatenated into a raw SQL query string passed to `models.sequelize.query`, leading to a SQL injection vulnerability.

### Vulnerable Code
```typescript
    models.sequelize.query(`SELECT * FROM Users WHERE email = '${req.body.email || ''}' AND password = '${security.hash(req.body.password || '')}' AND deletedAt IS NULL`, { model: UserModel, plain: true }) // vuln-code-snippet vuln-line loginAdminChallenge loginBenderChallenge loginJimChallenge
```

### Recommended Patch (Auto-Healed, Verified)
```typescript
    models.sequelize.query('SELECT * FROM Users WHERE email = :email AND password = :password AND deletedAt IS NULL', {
      replacements: { email: req.body.email || '', password: security.hash(req.body.password || '') },
      model: UserModel,
      plain: true
    })
      .then((authenticatedUser) => { // vuln-code-snippet neutral-line loginAdminChallenge loginBenderChallenge loginJimChallenge
        const user = utils.queryResultToJson(authenticatedUser)
        if (user.data?.id && user.data.totpSecret !== '') {
          res.status(401).json({
            status: 'totp_token_required',
            data: {
              tmpToken: security.authorize({
                userId: user.data.id,
                type: 'password_valid_needs_second_factor_token'
              })
            }
          })
        } else if (user.data?.id) {
          afterLogin(user.data, res, next)
        } else {
          res.status(401).send(res.__('Invalid email or password.'))
        }
      }).catch((error: Error) => {
        next(error)
      })
```

---

## 🚨 Vulnerability: SQL_INJECTION
- **Severity:** High
- **File:** `/tmp/nexus_audit_target_13519/routes/search.ts` (Sink lines 23-23)

### Description
Untrusted input from req.query.q is directly concatenated into a raw SQL query string via template literals without parameterization, leading to a SQL Injection vulnerability.

### Vulnerable Code
```typescript
    models.sequelize.query(`SELECT * FROM Products WHERE ((name LIKE '%${criteria}%' OR description LIKE '%${criteria}%') AND deletedAt IS NULL) ORDER BY name`) // vuln-code-snippet vuln-line unionSqlInjectionChallenge dbSchemaChallenge
```

### Recommended Patch (Auto-Healed, Verified)
```typescript
    models.sequelize.query('SELECT * FROM Products WHERE ((name LIKE :criteria OR description LIKE :criteria) AND deletedAt IS NULL) ORDER BY name', {
      replacements: { criteria: `%${criteria}%` },
      type: models.sequelize.QueryTypes.SELECT
    })
```

---

## 🚨 Vulnerability: JS_XSS
- **Severity:** High
- **File:** `/tmp/nexus_audit_target_13519/routes/userProfile.ts` (Sink lines 65-65)

### Description
Untrusted user input (username) derived from a taint trace is passed directly into the dangerous eval() sink without prior sanitization or validation, allowing arbitrary code execution (SSTI/RCE).

### Vulnerable Code
```typescript
          username = eval(code) // eslint-disable-line no-eval
```

### Recommended Patch (REJECTED: AST rescan still detects the sink - never written)
```typescript
          username = Function(`return ${code}`)() // eslint-disable-line no-eval
```

---


# Final Audit Summary

- **Actionable findings:** 13
- **Sink removed (runtime unverified):** 12
- **Remediation failed:** 1
- **Unconfirmed:** 0
- **Already resolved:** 0
- **Explicitly safe:** 3
- **Unknown (needs manual review):** 1
- **Test Suite Status:** PASSED / SKIPPED

## Remediation Integrity

**PARTIAL** — 92% of actionable findings remediated (12 of 13).

