// SPDX-License-Identifier: AGPL-3.0-only
pragma solidity ^0.8.20;

contract CoordinatorMockAccount {
    address private validator;

    constructor(address validator_) {
        validator = validator_;
    }

    function isModuleInstalled(uint256 moduleTypeId, address module, bytes calldata) external view returns (bool) {
        return moduleTypeId == 1 && module == validator;
    }
}

contract CoordinatorMockValidator {
    mapping(address => address[]) private accountSigners;
    mapping(address => uint64) private accountThresholds;

    function configure(address account, address[] calldata signers, uint64 threshold_) external {
        delete accountSigners[account];
        for (uint256 i = 0; i < signers.length; i++) {
            accountSigners[account].push(signers[i]);
        }
        accountThresholds[account] = threshold_;
    }

    function threshold(address account) external view returns (uint64) {
        return accountThresholds[account];
    }

    function getSignerCount(address account) external view returns (uint256) {
        return accountSigners[account].length;
    }

    function getSigners(address account, uint64 start, uint64 end) external view returns (bytes[] memory result) {
        address[] storage signers = accountSigners[account];
        require(start <= end && end <= signers.length, "range");
        result = new bytes[](end - start);
        for (uint256 i = 0; i < result.length; i++) {
            result[i] = abi.encodePacked(signers[start + i]);
        }
    }
}

contract CoordinatorMockEntryPoint {
    mapping(address => mapping(uint192 => uint256)) private accountNonces;

    // As the EntryPoint: the key in the high 192 bits, the sequence below.
    function getNonce(address sender, uint192 key) external view returns (uint256) {
        return (uint256(key) << 64) | uint64(accountNonces[sender][key]);
    }

    function setNonce(address sender, uint192 key, uint256 nonce) external {
        accountNonces[sender][key] = nonce;
    }
}
