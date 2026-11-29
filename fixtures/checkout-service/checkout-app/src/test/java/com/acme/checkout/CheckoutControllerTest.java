package com.acme.checkout;

import static org.springframework.test.web.servlet.request.MockMvcRequestBuilders.post;
import static org.springframework.test.web.servlet.result.MockMvcResultMatchers.jsonPath;
import static org.springframework.test.web.servlet.result.MockMvcResultMatchers.status;

import org.junit.jupiter.api.Test;
import org.springframework.beans.factory.annotation.Autowired;
import org.springframework.boot.test.context.SpringBootTest;
import org.springframework.boot.webmvc.test.autoconfigure.AutoConfigureMockMvc;
import org.springframework.http.MediaType;
import org.springframework.test.web.servlet.MockMvc;

@SpringBootTest
@AutoConfigureMockMvc
class CheckoutControllerTest {
    @Autowired
    MockMvc mvc;

    @Test
    void aLargeOrderGetsTheVolumeDiscount() throws Exception {
        String body = """
                {"customerId": "c-42", "lines": [
                  {"sku": "mug", "quantity": 12, "unitPrice": 10.00}
                ]}""";

        // 12 items on one line: the volume rate is 5 + 1 = 6 percent of 120.00.
        mvc.perform(post("/checkout").contentType(MediaType.APPLICATION_JSON).content(body))
                .andExpect(status().isCreated())
                .andExpect(jsonPath("$.approved").value(true))
                .andExpect(jsonPath("$.discount").value(7.20))
                .andExpect(jsonPath("$.amount").value(112.80));
    }

    @Test
    void aLoyaltyMemberGetsTheBonus() throws Exception {
        String body = """
                {"customerId": "m-7", "lines": [
                  {"sku": "mug", "quantity": 1, "unitPrice": 50.00}
                ]}""";

        mvc.perform(post("/checkout").contentType(MediaType.APPLICATION_JSON).content(body))
                .andExpect(status().isCreated())
                .andExpect(jsonPath("$.discount").value(1.00));
    }

    @Test
    void anOrderOverTheCardLimitIsDeclined() throws Exception {
        String body = """
                {"customerId": "c-1", "lines": [
                  {"sku": "sofa", "quantity": 1, "unitPrice": 20000.00}
                ]}""";

        mvc.perform(post("/checkout").contentType(MediaType.APPLICATION_JSON).content(body))
                .andExpect(status().isPaymentRequired())
                .andExpect(jsonPath("$.approved").value(false));
    }
}
